//! Operator-configured, read-only Octopus v1 sources. Credentials and raw
//! responses deliberately have no debug representation or transport schema.

mod network;
mod offline;

use atoll_kraken::canonical_json;
use atoll_store::BlobId;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

const MAX_ROWS: usize = 10_000;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_COLLECTIONS: usize = 128;

/// Source failures have fixed messages. Never attach a gRPC status, response
/// body, endpoint, credential, filesystem path or parse error to these errors.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SourceError {
    /// The configured protocol or export is outside the supported range.
    #[error("Octopus requires the versioned v1 interface")]
    Version,
    /// The origin is outside server policy or lacks transport protection.
    #[error("Octopus origin is not allowed")]
    Origin,
    /// A concrete collection name is required for every scan.
    #[error("invalid Octopus collection selection")]
    Collection,
    /// Authentication metadata was unavailable or rejected.
    #[error("Octopus authentication failed")]
    Credential,
    /// The service remained unavailable within the retry and time limits.
    #[error("Octopus read failed or timed out")]
    Read,
    /// A structurally invalid input cannot be reconciled safely.
    #[error("invalid Octopus page or export")]
    Invalid,
    /// A resource budget was exhausted, so no partial scan can proceed.
    #[error("Octopus scan limit exceeded")]
    Limit,
    /// There is no snapshot token on the source protocol.
    #[error("Octopus changed during verification, retry with a stable source")]
    Changed,
}

/// One observed row. This is private staging data, never a public diagnostic.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Canonical external key, or a one-way marker for invalid identities.
    pub key: String,
    /// Increments with every write, including in-place replacements.
    pub version: u64,
    /// Increments when the writer preserves a previous document.
    pub revision: u64,
    /// Unmapped JSON object.
    pub value: Value,
    /// BLAKE3 of the canonical source payload.
    pub digest: String,
    /// Cached, expiring or marked for deletion.
    pub transient: bool,
    /// Safe reason a row cannot be imported, even with an explicit mapping.
    pub issue: Option<String>,
}

/// Trusted server-side source. Never deserialize this from operation input.
#[derive(Clone)]
pub struct Source(Reader);

#[derive(Clone)]
enum Reader {
    Network(network::Network),
    Offline(Vec<Record>),
}

impl Source {
    /// Pin the v1 gRPC service at an exact allowed origin. The environment
    /// variable is read on each scan, so rotating a token needs no replan.
    pub fn network(
        base_url: &str,
        allowlist: &[String],
        credential_env: &str,
        api_version: u32,
        namespaces: Vec<String>,
    ) -> Result<Self, SourceError> {
        check_version(api_version)?;
        network::Network::new(base_url, allowlist, credential_env, namespaces)
            .map(|network| Self(Reader::Network(network)))
    }

    /// Parse an offline JSON envelope containing exported collections.
    pub fn export(bytes: &[u8]) -> Result<Self, SourceError> {
        offline::export(bytes).map(|rows| Self(Reader::Offline(rows)))
    }

    /// Read one MongoDB collection from a plain or gzip-compressed BSON dump.
    /// The dump itself has no API marker, so the operator pins its version.
    pub fn dump(api_version: u32, namespace: &str, bytes: &[u8]) -> Result<Self, SourceError> {
        check_version(api_version)?;
        offline::dump(namespace, bytes).map(|rows| Self(Reader::Offline(rows)))
    }

    /// Scan all selected rows or return an error. Never return partial pages.
    pub async fn scan(&self) -> Result<Vec<Record>, SourceError> {
        match &self.0 {
            Reader::Network(network) => network.scan().await,
            Reader::Offline(rows) => Ok(rows.clone()),
        }
    }
}

fn check_version(version: u32) -> Result<(), SourceError> {
    if version != 1 {
        return Err(SourceError::Version);
    }
    Ok(())
}

// Parsing straight into a map would silently replace earlier collections,
// selectors or payload fields, including keys with equivalent JSON escapes.
pub(super) fn unique_json(bytes: &[u8]) -> Result<Value, SourceError> {
    serde_json::from_slice::<Unique>(bytes)
        .map(|v| v.0)
        .map_err(|_| SourceError::Invalid)
}

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_any(JsonVisitor).map(Self)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON with unique object keys")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut fields = serde_json::Map::new();
        while let Some((key, Unique(value))) = map.next_entry()? {
            if fields.insert(key, value).is_some() {
                return Err(serde::de::Error::custom("duplicate object key"));
            }
        }
        Ok(Value::Object(fields))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Value::Array(items))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }
}

fn namespace_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "system"
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Check the permanent v1 key grammar, including the canonical UUID spelling.
pub fn valid_key(key: &str) -> bool {
    key.split_once('.').is_some_and(|(namespace, id)| {
        namespace_valid(namespace)
            && Uuid::try_parse(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id)
    })
}

impl Record {
    fn verify(mut self, namespace: &str, claimed: Option<&Value>) -> Result<Self, SourceError> {
        if !valid_key(&self.key) || self.key.split_once('.').map(|k| k.0) != Some(namespace) {
            self.key = format!("invalid-{}", BlobId::digest(self.key.as_bytes()));
            self.issue = Some("invalid or out-of-scope source key".into());
        } else if self.revision == 0
            || self.version < self.revision
            || self.version > i64::MAX as u64
        {
            self.issue = Some("invalid source version or revision".into());
        } else if !self.value.is_object() {
            self.issue = Some("source data is not an object".into());
        }
        let bytes = canonical_json(&self.value).map_err(|_| SourceError::Invalid)?;
        self.digest = BlobId::digest(&bytes).to_string();
        if claimed.is_some_and(|v| v.as_str() != Some(&self.digest)) {
            self.issue = Some("source digest mismatch".into());
        }
        Ok(self)
    }
}
