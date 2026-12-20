use std::{collections::BTreeSet, time::Duration};

use prost::Message;
use prost_types::{Struct, Timestamp, value::Kind};
use serde_json::Value;
use tokio::time::{sleep, timeout};
use tonic::{
    Code, Request,
    client::Grpc,
    metadata::{Ascii, MetadataValue},
    transport::{Channel, ClientTlsConfig, Endpoint},
};
use tonic_prost::ProstCodec;
use url::{Host, Url};

use super::{MAX_BYTES, MAX_COLLECTIONS, MAX_ROWS, Record, SourceError, namespace_valid};

const PAGE_SIZE: i32 = 100;
const SCAN_DEADLINE: Duration = Duration::from_secs(20);
const READ_DEADLINE: Duration = Duration::from_secs(4);
// The only RPC this adapter knows. Wire tags below cover the read projection.
const QUERY: &str = "/octopus_sdk.v1.Octopus/Query";

#[derive(Clone)]
pub(super) struct Network {
    origin: Url,
    credential_env: String,
    namespaces: Vec<String>,
}

fn origin(base: &str) -> Result<Url, SourceError> {
    let url = Url::parse(base).map_err(|_| SourceError::Origin)?;
    let local = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(SourceError::Origin);
    }
    Ok(url)
}

impl Network {
    pub(super) fn new(
        base: &str,
        allowlist: &[String],
        credential_env: &str,
        namespaces: Vec<String>,
    ) -> Result<Self, SourceError> {
        let endpoint = origin(base)?;
        if !allowlist
            .iter()
            .any(|entry| origin(entry).as_ref() == Ok(&endpoint))
        {
            return Err(SourceError::Origin);
        }
        if namespaces.is_empty()
            || namespaces.len() > MAX_COLLECTIONS
            || namespaces.iter().any(|name| !namespace_valid(name))
            || namespaces.iter().collect::<BTreeSet<_>>().len() != namespaces.len()
        {
            return Err(SourceError::Collection);
        }
        if credential_env.is_empty()
            || !credential_env
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(SourceError::Credential);
        }
        Ok(Self {
            origin: endpoint,
            credential_env: credential_env.into(),
            namespaces,
        })
    }

    pub(super) async fn scan(&self) -> Result<Vec<Record>, SourceError> {
        let secret = std::env::var(&self.credential_env).map_err(|_| SourceError::Credential)?;
        self.read(&secret).await
    }

    async fn read(&self, secret: &str) -> Result<Vec<Record>, SourceError> {
        if secret.trim().is_empty() || secret.len() > 8192 {
            return Err(SourceError::Credential);
        }
        let mut token: MetadataValue<Ascii> =
            secret.parse().map_err(|_| SourceError::Credential)?;
        token.set_sensitive(true);
        let mut endpoint = Endpoint::from_shared(self.origin.as_str().to_owned())
            .map_err(|_| SourceError::Origin)?
            .connect_timeout(READ_DEADLINE);
        if self.origin.scheme() == "https" {
            endpoint = endpoint
                .tls_config(ClientTlsConfig::new().with_native_roots())
                .map_err(|_| SourceError::Read)?;
        }
        timeout(SCAN_DEADLINE, async {
            let channel = endpoint.connect_lazy();
            let rows = self.pages(&channel, &token).await?;
            // v1 cannot pin an atomic snapshot. Compare independent reads,
            // including every retained version, before offering a plan.
            if rows != self.pages(&channel, &token).await? {
                return Err(SourceError::Changed);
            }
            Ok(rows)
        })
        .await
        .map_err(|_| SourceError::Read)?
    }

    async fn pages(
        &self,
        channel: &Channel,
        token: &MetadataValue<Ascii>,
    ) -> Result<Vec<Record>, SourceError> {
        let mut rows = Vec::new();
        let mut remaining = MAX_BYTES;
        for namespace in &self.namespaces {
            let mut page = 1;
            loop {
                let result = query(channel, token, namespace, page).await?;
                remaining = remaining
                    .checked_sub(result.encoded_len())
                    .ok_or(SourceError::Limit)?;
                let nav = result.navigation.ok_or(SourceError::Invalid)?;
                let count = result.rows.len();
                if count > PAGE_SIZE as usize || rows.len() + count > MAX_ROWS {
                    return Err(SourceError::Limit);
                }
                // The total count can be cached. Only the server's lookahead
                // knows whether there is another page.
                if nav.page != page
                    || nav.size != PAGE_SIZE
                    || nav
                        .next
                        .is_some_and(|next| next != page + 1 || count != PAGE_SIZE as usize)
                {
                    return Err(SourceError::Invalid);
                }
                for row in result.rows {
                    rows.push(row.record(namespace)?);
                }
                let Some(next) = nav.next else { break };
                page = next;
            }
        }
        Ok(rows)
    }
}

async fn query(
    channel: &Channel,
    token: &MetadataValue<Ascii>,
    namespace: &str,
    page: i32,
) -> Result<Batch, SourceError> {
    for attempt in 0..=2 {
        if attempt != 0 {
            sleep(Duration::from_millis(100 * attempt)).await;
        }
        let mut request = Request::new(Selection {
            pattern: format!("{namespace}.*"),
            history: true,
            window: Some(Window {
                page,
                size: PAGE_SIZE,
            }),
            storage: 1,
        });
        request
            .metadata_mut()
            .insert("authorization", token.clone());
        request.set_timeout(READ_DEADLINE);
        let path = QUERY.parse().map_err(|_| SourceError::Invalid)?;
        let result = timeout(READ_DEADLINE, async {
            let mut client = Grpc::new(channel.clone()).max_decoding_message_size(4 * 1024 * 1024);
            client.ready().await.map_err(|_| Code::Unavailable)?;
            client
                .unary(request, path, ProstCodec::default())
                .await
                .map(|response| response.into_inner())
                .map_err(|status| status.code())
        })
        .await;
        match result {
            Ok(Ok(response)) => return Ok(response),
            Ok(Err(Code::Unimplemented)) => return Err(SourceError::Version),
            Ok(Err(Code::Unauthenticated | Code::PermissionDenied)) => {
                return Err(SourceError::Credential);
            }
            Err(_) | Ok(Err(Code::Unavailable | Code::DeadlineExceeded)) => continue,
            Ok(Err(_)) => return Err(SourceError::Read),
        }
    }
    Err(SourceError::Read)
}

#[derive(Clone, Message)]
struct Selection {
    #[prost(string, tag = "1")]
    pattern: String,
    #[prost(bool, tag = "2")]
    history: bool,
    #[prost(message, optional, tag = "7")]
    window: Option<Window>,
    #[prost(int32, tag = "8")]
    storage: i32,
}

#[derive(Clone, Message)]
struct Window {
    #[prost(int32, tag = "1")]
    page: i32,
    #[prost(int32, tag = "2")]
    size: i32,
}

#[derive(Clone, Message)]
struct Batch {
    #[prost(message, repeated, tag = "1")]
    rows: Vec<Versioned>,
    #[prost(message, optional, tag = "2")]
    navigation: Option<Navigation>,
}

#[derive(Clone, Message)]
struct Navigation {
    #[prost(int32, tag = "1")]
    page: i32,
    #[prost(int32, tag = "2")]
    size: i32,
    #[prost(int32, optional, tag = "5")]
    next: Option<i32>,
}

#[derive(Clone, Message)]
struct Versioned {
    #[prost(message, optional, tag = "1")]
    document: Option<Document>,
    #[prost(int64, tag = "3")]
    revision: i64,
    #[prost(int64, tag = "5")]
    version: i64,
}

#[derive(Clone, Message)]
struct Document {
    #[prost(string, tag = "1")]
    key: String,
    #[prost(message, optional, tag = "2")]
    data: Option<Struct>,
    #[prost(message, optional, tag = "4")]
    expiry: Option<Timestamp>,
    #[prost(message, optional, tag = "5")]
    deletion: Option<Timestamp>,
    #[prost(int32, optional, tag = "6")]
    storage: Option<i32>,
}

impl Versioned {
    fn record(self, namespace: &str) -> Result<Record, SourceError> {
        let document = self.document.ok_or(SourceError::Invalid)?;
        let value = document.data.and_then(object).unwrap_or_default();
        let issue = match document.storage {
            None | Some(1 | 2) => None,
            Some(_) => Some("unknown source storage".into()),
        };
        Record {
            key: document.key,
            version: self.version.try_into().unwrap_or_default(),
            revision: self.revision.try_into().unwrap_or_default(),
            transient: document.expiry.is_some()
                || document.deletion.is_some()
                || document.storage == Some(2),
            value,
            digest: String::new(),
            issue,
        }
        .verify(namespace, None)
    }
}

fn object(data: Struct) -> Option<Value> {
    data.fields
        .into_iter()
        .map(|(key, value)| Some((key, decode(value)?)))
        .collect::<Option<_>>()
        .map(Value::Object)
}

fn decode(value: prost_types::Value) -> Option<Value> {
    Some(match value.kind? {
        Kind::NullValue(0) => Value::Null,
        Kind::NullValue(_) => return None,
        Kind::NumberValue(n) => Value::Number(serde_json::Number::from_f64(n)?),
        Kind::StringValue(s) => Value::String(s),
        Kind::StructValue(s) => object(s)?,
        Kind::BoolValue(b) => Value::Bool(b),
        Kind::ListValue(list) => {
            Value::Array(list.values.into_iter().map(decode).collect::<Option<_>>()?)
        }
    })
}

#[cfg(test)]
mod tests;
