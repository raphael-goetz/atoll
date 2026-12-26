//! One attempt uses one DNS snapshot, one pinned connection and no client retries.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use reqwest::{
    Client, Response, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER},
};
use tokio::time::{Instant, timeout_at};
use url::{Host, Url};

const TOTAL: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(3);
const EXCERPT_BYTES: usize = 256;

pub(super) struct Outcome {
    pub(super) status: Option<u16>,
    pub(super) latency_ms: u64,
    pub(super) excerpt: String,
    pub(super) error: Option<String>,
    /// Delay a rate-limited receiver asked for.
    pub(super) retry_after: Option<Duration>,
}

// Never persist reqwest errors. They may include the URL or server-provided data.
#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub(crate) enum Failure {
    #[error("egress_denied")]
    Denied,
    #[error("dns")]
    Dns,
    #[error("timeout")]
    Timeout,
    #[error("connect")]
    Connect,
    #[error("transport")]
    Transport,
    #[error("redirect")]
    Redirect,
    #[error("http")]
    Http,
}

fn public(ip: IpAddr) -> bool {
    // Include shared, documentation and transition ranges as well as local
    // networks. In particular, never route to a mapped IPv4 address unchecked.
    match ip.to_canonical() {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
                // Azure's platform virtual address is outside link-local space.
                | [168, 63, 129, 16]
        ),
        IpAddr::V6(ip) => {
            // Only global unicast. Exclude IETF assignments (including Teredo),
            // documentation and 6to4 tunnels to embedded IPv4 destinations.
            let [first, second, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0x0fff)
                )
        }
    }
}

/// Where an address leads, for callers with their own private-target rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reach {
    /// Global unicast.
    Public,
    /// Loopback or a private network.
    Private,
    /// Link-local, which includes most cloud metadata services.
    LinkLocal,
    /// Other cloud metadata addresses and every other special range.
    Refused,
}

pub(crate) fn reach(ip: IpAddr) -> Reach {
    let ip = ip.to_canonical();
    if public(ip) {
        return Reach::Public;
    }
    let link_local = match ip {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    };
    if link_local {
        return Reach::LinkLocal;
    }
    let private = match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            // Two clouds place metadata services inside the unique local range.
            ip.is_loopback()
                || first & 0xfe00 == 0xfc00
                    && !matches!((first, second), (0xfd00, 0xec2) | (0xfd20, 0xce))
        }
    };
    if private {
        Reach::Private
    } else {
        Reach::Refused
    }
}

fn permitted(ip: IpAddr, private: bool, plaintext: bool) -> bool {
    (private || public(ip)) && (!plaintext || ip.to_canonical().is_loopback())
}

fn endpoint(raw: &str, private: bool, development_http: bool) -> Result<Url, Failure> {
    if raw.len() > 2048 || raw.contains(['\\', ' ']) || raw.chars().any(char::is_control) {
        return Err(Failure::Denied);
    }
    let url = Url::parse(raw).map_err(|_| Failure::Denied)?;
    let plaintext = url.scheme() == "http";
    if !(url.scheme() == "https" || plaintext && development_http && private)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(Failure::Denied);
    }
    let allowed = match url.host().ok_or(Failure::Denied)? {
        Host::Ipv4(ip) => permitted(ip.into(), private, plaintext),
        Host::Ipv6(ip) => permitted(ip.into(), private, plaintext),
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            let local = name == "localhost" || name.ends_with(".localhost");
            !name.is_empty() && (!local || private) && (!plaintext || name == "localhost")
        }
    };
    allowed.then_some(url).ok_or(Failure::Denied)
}

pub(super) fn validate_url(raw: &str, allow_private: bool, development_http: bool) -> bool {
    endpoint(raw, allow_private, development_http).is_ok()
}

// A custom resolver has no fallback to a second system lookup. Retain the
// original hostname in the request for Host, SNI and certificate verification.
#[derive(Debug, Eq, PartialEq)]
struct Pinned(SocketAddr);

impl Resolve for Pinned {
    fn resolve(&self, _: Name) -> Resolving {
        let addresses: Addrs = Box::new(std::iter::once(self.0));
        Box::pin(std::future::ready(Ok(addresses)))
    }
}

/// What a caller does with one resolved address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Answer {
    /// A request may connect to it.
    Use,
    /// Leave it out and go on with the others.
    Skip,
    /// Refuse the whole set.
    Refuse,
}

impl Answer {
    fn allow(allowed: bool) -> Self {
        if allowed { Self::Use } else { Self::Refuse }
    }
}

/// Every usable address in the order of the answers, never empty.
fn select(
    answers: impl IntoIterator<Item = SocketAddr>,
    judge: impl Fn(IpAddr) -> Answer,
) -> Result<Vec<SocketAddr>, Failure> {
    let mut usable = Vec::new();
    let mut skipped = false;
    for address in answers {
        match judge(address.ip()) {
            Answer::Use if usable.contains(&address) => {}
            Answer::Use => usable.push(address),
            Answer::Skip => skipped = true,
            Answer::Refuse => return Err(Failure::Denied),
        }
    }
    match (usable.is_empty(), skipped) {
        (false, _) => Ok(usable),
        (true, true) => Err(Failure::Denied),
        (true, false) => Err(Failure::Dns),
    }
}

/// Resolve the host of `url` once and return every address a request may
/// connect to, in order and never empty.
pub(crate) async fn resolve(
    url: &Url,
    judge: impl Fn(IpAddr) -> Answer,
) -> Result<Vec<SocketAddr>, Failure> {
    let port = url.port_or_known_default().ok_or(Failure::Denied)?;
    match url.host().ok_or(Failure::Denied)? {
        Host::Ipv4(ip) => select([SocketAddr::new(ip.into(), port)], judge),
        Host::Ipv6(ip) => select([SocketAddr::new(ip.into(), port)], judge),
        Host::Domain(name) => {
            let addresses = tokio::net::lookup_host((name, port))
                .await
                .map_err(|_| Failure::Dns)?;
            select(addresses, judge)
        }
    }
}

async fn client(url: &Url, private: bool) -> Result<Client, Failure> {
    let plaintext = url.scheme() == "http";
    let judge = |ip| Answer::allow(permitted(ip, private, plaintext));
    // One attempt uses one connection, so a delivery keeps the first address.
    let first = resolve(url, judge).await?.into_iter().next();
    let pinned = Pinned(first.ok_or(Failure::Dns)?);
    Client::builder()
        .tls_backend_rustls()
        .dns_resolver(pinned)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(CONNECT)
        .timeout(TOTAL)
        .build()
        .map_err(|_| Failure::Transport)
}

// A receiver can echo signatures, credentials or arbitrary user content.
// Retain only generic diagnostic words from a short prefix, even on success.
fn diagnostic(bytes: &[u8]) -> String {
    let mut result = String::new();
    for word in String::from_utf8_lossy(bytes).split_ascii_whitespace() {
        let safe = match word.to_ascii_lowercase().as_str() {
            "ok" | "accepted" | "bad" | "request" | "invalid" | "signature" | "error"
            | "forbidden" | "unauthorized" | "failed" | "too" | "many" | "requests" | "rate"
            | "limit" | "limited" | "exceeded" | "service" | "unavailable" | "busy" | "try"
            | "again" | "later" | "internal" | "server" | "timeout" | "received" | "duplicate"
            | "event" | "not" | "found" => word,
            _ => "[redacted]",
        };
        if result.len() + safe.len() + usize::from(!result.is_empty()) > EXCERPT_BYTES {
            break;
        }
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(safe);
    }
    result
}

/// `Retry-After` in seconds. Discord may send a fraction. Dates are ignored:
/// the normal backoff applies. The caller caps the result.
fn delay(headers: &HeaderMap) -> Option<Duration> {
    let seconds: f64 = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if seconds.is_nan() || seconds < 0.0 {
        return None;
    }
    Some(Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX))
}

async fn excerpt(mut response: Response) -> String {
    let mut bytes = Vec::with_capacity(EXCERPT_BYTES);
    while bytes.len() < EXCERPT_BYTES {
        let Ok(Some(chunk)) = response.chunk().await else {
            break;
        };
        bytes.extend_from_slice(&chunk[..chunk.len().min(EXCERPT_BYTES - bytes.len())]);
    }
    diagnostic(&bytes)
}

pub(super) async fn send(
    url: &str,
    allow_private: bool,
    development_http: bool,
    event_id: &str,
    timestamp: &str,
    signature: &str,
    body: Vec<u8>,
) -> Outcome {
    let start = Instant::now();
    let deadline = start + TOTAL;
    let post = async {
        let url = endpoint(url, allow_private, development_http)?;
        let mut signed = HeaderValue::from_str(signature).map_err(|_| Failure::Transport)?;
        signed.set_sensitive(true);
        client(&url, allow_private)
            .await?
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", event_id)
            .header("X-Atoll-Event-Id", event_id)
            .header("X-Atoll-Timestamp", timestamp)
            .header("X-Atoll-Signature", signed)
            .body(body)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    Failure::Timeout
                } else if error.is_connect() {
                    Failure::Connect
                } else {
                    Failure::Transport
                }
            })
    };
    let mut retry_after = None;
    let (status, excerpt, error) = match timeout_at(deadline, post).await {
        Ok(Ok(response)) => {
            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                retry_after = delay(response.headers());
            }
            let error = if status.is_redirection() {
                Some(Failure::Redirect)
            } else {
                (!status.is_success()).then_some(Failure::Http)
            };
            // The status acknowledges delivery. A stalled diagnostic body
            // must not turn a successful acknowledgement into a retry.
            let text = timeout_at(deadline, excerpt(response))
                .await
                .unwrap_or_default();
            (Some(status.as_u16()), text, error)
        }
        Ok(Err(error)) => (None, String::new(), Some(error)),
        Err(_) => (None, String::new(), Some(Failure::Timeout)),
    };
    Outcome {
        status,
        latency_ms: start.elapsed().as_millis() as u64,
        excerpt,
        error: error.map(|e| e.to_string()),
        retry_after,
    }
}

#[cfg(test)]
mod tests;
