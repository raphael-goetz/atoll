//! The provider interface and the OpenAI-compatible HTTP client.
//!
//! The same client serves both provider kinds. A remote provider carries an
//! [ApiKey] that is sent only in the `Authorization` header. A local
//! provider has no key and must resolve to this machine or a private
//! address. Errors are a closed set of fixed messages, so neither the key
//! nor a provider response body can reach a log, a plan or a caller.

use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    time::Duration,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Host, Url};
use zeroize::Zeroizing;

/// Largest provider response the client will read.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Longest wait for a connection. The HTTP client divides it among the
/// addresses of a name, so a silent one leaves time for the next.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Where inference runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// A remote OpenAI-compatible service with an operator-supplied key.
    /// Paid spending stays disabled until a cost budget is configured.
    Remote,
    /// An OpenAI-compatible server on loopback or a private network, such
    /// as a local inference server. No key and no cost.
    Local,
}

/// Non-secret provider configuration. Safe to show to any assistant user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderSettings {
    /// Where inference runs.
    pub kind: ProviderKind,
    /// Base URL of the API, such as `https://api.example.com/v1`. The client
    /// appends `/chat/completions`.
    pub endpoint: String,
    /// Model name sent with each request.
    pub model: String,
}

/// Rejected provider settings. Messages never repeat the input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// The endpoint is not an acceptable URL for this kind.
    #[error("{0}")]
    Endpoint(&'static str),
    /// The model name is empty, too long or contains control characters.
    #[error("Use a model name of 1-128 printable characters")]
    Model,
    /// A remote provider needs a key, a local one must not have one.
    #[error("{0}")]
    Key(&'static str),
}

impl ProviderSettings {
    /// Check the endpoint and model. Remote endpoints use HTTPS, except a
    /// loopback address for a local relay. Local endpoints resolve to
    /// loopback or a private address. Credentials, queries and fragments in
    /// the URL are rejected because they would be logged by intermediaries.
    pub fn validate(&self) -> Result<Url, SettingsError> {
        if self.model.is_empty()
            || self.model.len() > 128
            || self.model.chars().any(|c| c.is_control())
        {
            return Err(SettingsError::Model);
        }
        let mut url = Url::parse(&self.endpoint)
            .map_err(|_| SettingsError::Endpoint("Use an absolute http or https endpoint"))?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(SettingsError::Endpoint(
                "Remove credentials, query and fragment from the endpoint",
            ));
        }
        let host = url
            .host()
            .ok_or(SettingsError::Endpoint("The endpoint needs a host"))?;
        let loopback = match host {
            Host::Domain(name) => name == "localhost",
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
        };
        let private = loopback
            || match host {
                Host::Ipv4(ip) => ip.is_private(),
                Host::Ipv6(ip) => {
                    IpAddr::V6(ip).is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00
                }
                Host::Domain(name) => name.ends_with(".local") || name.ends_with(".internal"),
            };
        match (self.kind, url.scheme()) {
            (_, "https") => {}
            (ProviderKind::Remote, "http") if loopback => {}
            (ProviderKind::Local, "http") if private => {}
            (ProviderKind::Remote, _) => {
                return Err(SettingsError::Endpoint("Use HTTPS for a remote provider"));
            }
            (ProviderKind::Local, _) => {
                return Err(SettingsError::Endpoint(
                    "A local provider must use loopback or a private address",
                ));
            }
        }
        if self.kind == ProviderKind::Local && !private {
            return Err(SettingsError::Endpoint(
                "A local provider must use loopback or a private address",
            ));
        }
        if !url.path().ends_with('/') {
            let path = format!("{}/", url.path());
            url.set_path(&path);
        }
        url.join("chat/completions")
            .map_err(|_| SettingsError::Endpoint("Use an absolute http or https endpoint"))
    }
}

/// A provider credential. It has no serializer, its [Debug] output is
/// redacted and the memory is cleared on drop.
#[derive(Clone)]
pub struct ApiKey(Zeroizing<String>);

impl ApiKey {
    /// Wrap a key. Rejects empty, oversized and non-printable values so the
    /// header cannot be split.
    pub fn new(value: impl Into<String>) -> Result<Self, SettingsError> {
        let value = Zeroizing::new(value.into());
        if value.is_empty() || value.len() > 512 || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(SettingsError::Key(
                "Use a printable key of at most 512 bytes",
            ));
        }
        Ok(Self(value))
    }

    /// The raw key, for sealing at rest. Never log or return it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(redacted)")
    }
}

/// Speaker of one chat message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Instructions from Atoll.
    System,
    /// The signed-in user's prompt, or Atoll's repair feedback.
    User,
    /// A previous model answer.
    Assistant,
}

/// One chat message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Message {
    /// Speaker.
    pub role: Role,
    /// Text content.
    pub content: String,
}

impl Message {
    /// Build a message.
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
        }
    }
}

/// One bounded completion request.
#[derive(Clone, Debug)]
pub struct ChatRequest {
    /// Conversation so far.
    pub messages: Vec<Message>,
    /// Upper bound on generated tokens, reserved before sending.
    pub max_tokens: u32,
    /// Ask for a JSON object answer.
    pub json: bool,
}

/// Token counts reported by the provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    /// Tokens in the request.
    pub prompt_tokens: u64,
    /// Tokens in the answer.
    pub completion_tokens: u64,
}

impl Usage {
    /// Sum of both counts.
    pub fn total(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.completion_tokens)
    }
}

/// A model answer.
#[derive(Clone, Debug)]
pub struct Completion {
    /// Text of the first choice. Untrusted.
    pub content: String,
    /// Model reported by the provider, or the configured name.
    pub model: String,
    /// Reported usage, absent if the provider did not report it.
    pub usage: Option<Usage>,
}

/// Why a request failed. Each message is fixed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The request was not sent, for example because the endpoint refused
    /// the connection. Nothing can have been charged.
    #[error("The model provider is unreachable")]
    Unavailable,
    /// The provider answered with an error status.
    #[error("The model provider rejected the request with status {0}")]
    Rejected(u16),
    /// The provider answered with something other than a chat completion.
    #[error("The model provider returned an unreadable answer")]
    Protocol,
    /// The request may have been accepted and charged, but no answer
    /// arrived. It is never repeated automatically.
    #[error("The model provider did not answer in time; the request may still be charged")]
    Uncertain,
}

impl ProviderError {
    /// Could the provider have charged for this request?
    pub fn may_be_charged(self) -> bool {
        !matches!(self, Self::Unavailable)
    }
}

/// Boxed future returned by [Provider::complete].
pub type CompletionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Completion, ProviderError>> + Send + 'a>>;

/// A chat completion backend.
pub trait Provider: Send + Sync {
    /// Non-secret settings, shown in Studio next to every answer.
    fn settings(&self) -> &ProviderSettings;

    /// Send one request. Implementations never retry.
    fn complete<'a>(&'a self, request: &'a ChatRequest) -> CompletionFuture<'a>;
}

/// HTTP client for the OpenAI-compatible chat completions protocol.
pub struct OpenAiCompatible {
    settings: ProviderSettings,
    url: Url,
    key: Option<ApiKey>,
    http: reqwest::Client,
}

impl std::fmt::Debug for OpenAiCompatible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatible")
            .field("settings", &self.settings)
            .field("key", &self.key.as_ref().map(|_| "redacted"))
            .finish()
    }
}

impl OpenAiCompatible {
    /// Build a client. A remote provider requires a key, a local one
    /// rejects it. Redirects are never followed, so the key cannot be
    /// forwarded to another host.
    pub fn new(
        settings: ProviderSettings,
        key: Option<ApiKey>,
        timeout: Duration,
    ) -> Result<Self, SettingsError> {
        Self::build(settings, key, timeout, None)
    }

    /// Build a client that connects only to `addresses`, which the caller
    /// resolved and checked. They are tried in order until one accepts the
    /// connection. The host name stays in the request for the
    /// Host header and certificate verification, and is never looked up again.
    pub fn pinned(
        settings: ProviderSettings,
        key: Option<ApiKey>,
        timeout: Duration,
        addresses: &[SocketAddr],
    ) -> Result<Self, SettingsError> {
        Self::build(settings, key, timeout, Some(addresses))
    }

    fn build(
        settings: ProviderSettings,
        key: Option<ApiKey>,
        timeout: Duration,
        addresses: Option<&[SocketAddr]>,
    ) -> Result<Self, SettingsError> {
        let url = settings.validate()?;
        match (settings.kind, &key) {
            (ProviderKind::Remote, None) => {
                return Err(SettingsError::Key("A remote provider needs a key"));
            }
            (ProviderKind::Local, Some(_)) => {
                return Err(SettingsError::Key("A local provider takes no key"));
            }
            _ => {}
        }
        // A proxy from the environment would choose the destination itself.
        let mut http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(timeout);
        if let (Some(addresses), Some(Host::Domain(name))) = (addresses, url.host()) {
            http = http.resolve_to_addrs(name, addresses);
        }
        let http = http
            .build()
            .map_err(|_| SettingsError::Endpoint("The HTTP client is unavailable"))?;
        Ok(Self {
            settings,
            url,
            key,
            http,
        })
    }

    async fn send(&self, request: &ChatRequest) -> Result<Completion, ProviderError> {
        let mut body = json!({
            "model": self.settings.model,
            "messages": request.messages,
            "max_tokens": request.max_tokens,
            "temperature": 0,
            "stream": false,
        });
        if request.json {
            body["response_format"] = json!({"type": "json_object"});
        }
        let mut builder = self.http.post(self.url.clone()).json(&body);
        if let Some(key) = &self.key {
            let mut value =
                reqwest::header::HeaderValue::from_str(&format!("Bearer {}", key.expose()))
                    .map_err(|_| ProviderError::Unavailable)?;
            value.set_sensitive(true);
            builder = builder.header(reqwest::header::AUTHORIZATION, value);
        }
        let mut response = builder.send().await.map_err(|error| {
            if error.is_connect() || error.is_builder() {
                ProviderError::Unavailable
            } else {
                ProviderError::Uncertain
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(ProviderError::Rejected(status.as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| ProviderError::Uncertain)?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(ProviderError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        parse(&bytes, &self.settings.model)
    }
}

fn parse(bytes: &[u8], model: &str) -> Result<Completion, ProviderError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| ProviderError::Protocol)?;
    let content = value["choices"][0]["message"]["content"]
        .as_str()
        .ok_or(ProviderError::Protocol)?
        .to_owned();
    let usage = value["usage"].as_object().and_then(|usage| {
        Some(Usage {
            prompt_tokens: usage.get("prompt_tokens")?.as_u64()?,
            completion_tokens: usage.get("completion_tokens")?.as_u64()?,
        })
    });
    let model = value["model"]
        .as_str()
        .filter(|name| !name.is_empty() && name.len() <= 128)
        .unwrap_or(model)
        .to_owned();
    Ok(Completion {
        content,
        model,
        usage,
    })
}

impl Provider for OpenAiCompatible {
    fn settings(&self) -> &ProviderSettings {
        &self.settings
    }

    fn complete<'a>(&'a self, request: &'a ChatRequest) -> CompletionFuture<'a> {
        Box::pin(self.send(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(kind: ProviderKind, endpoint: &str) -> ProviderSettings {
        ProviderSettings {
            kind,
            endpoint: endpoint.into(),
            model: "m".into(),
        }
    }

    #[test]
    fn endpoints_follow_the_provider_kind() {
        let ok = settings(ProviderKind::Remote, "https://api.example.com/v1");
        assert_eq!(
            ok.validate().unwrap().as_str(),
            "https://api.example.com/v1/chat/completions"
        );
        for (kind, endpoint) in [
            (ProviderKind::Remote, "http://api.example.com/v1"),
            (ProviderKind::Remote, "https://user:pw@api.example.com/v1"),
            (ProviderKind::Remote, "https://api.example.com/v1?key=x"),
            (ProviderKind::Local, "http://api.example.com/v1"),
            (ProviderKind::Local, "ftp://127.0.0.1/v1"),
            (ProviderKind::Local, "http://169.254.169.254/v1"),
            (ProviderKind::Local, "http://[fe80::1]/v1"),
        ] {
            assert!(settings(kind, endpoint).validate().is_err(), "{endpoint}");
        }
        assert!(
            settings(ProviderKind::Local, "http://127.0.0.1:11434/v1")
                .validate()
                .is_ok()
        );
        assert!(
            settings(ProviderKind::Local, "http://10.0.0.4:8080/v1/")
                .validate()
                .is_ok()
        );
        assert!(
            settings(ProviderKind::Remote, "http://127.0.0.1:9/v1")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn keys_are_redacted_and_required_only_remotely() {
        let key = ApiKey::new("sk-synthetic-marker").unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey(redacted)");
        assert!(ApiKey::new("two\nlines").is_err());
        let remote = settings(ProviderKind::Remote, "https://api.example.com/v1");
        assert!(OpenAiCompatible::new(remote.clone(), None, Duration::from_secs(1)).is_err());
        let client =
            OpenAiCompatible::new(remote, Some(key.clone()), Duration::from_secs(1)).unwrap();
        assert!(!format!("{client:?}").contains("marker"));
        let local = settings(ProviderKind::Local, "http://127.0.0.1:1/v1");
        assert!(OpenAiCompatible::new(local, Some(key), Duration::from_secs(1)).is_err());
    }

    #[test]
    fn answers_are_parsed_without_trusting_extra_fields() {
        let body = br#"{"model":"fake-1","choices":[{"message":{"role":"assistant","content":"hi"}}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#;
        let completion = parse(body, "configured").unwrap();
        assert_eq!(completion.content, "hi");
        assert_eq!(completion.model, "fake-1");
        assert_eq!(completion.usage.unwrap().total(), 4);
        assert_eq!(parse(b"{}", "m").unwrap_err(), ProviderError::Protocol);
    }
}
