//! Public, immutable ZIP downloads. Only the published catalog can resolve an
//! address. The management API and its credentials are not used on this route.

mod public;
pub use public::{PublicLimits, serve as serve_public};

use std::{
    collections::HashMap,
    hash::Hash,
    io,
    net::{IpAddr, SocketAddr},
    ops::Range,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_pack::host::{CHUNK_SIZE, PackHost, PackReader};
use atoll_store::BlobId;
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode, header, response::Builder},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::stream;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::spawn_blocking,
};

/// Budgets for the public pack route, independent of management operations.
#[derive(Clone, Copy, Debug)]
pub struct PackLimits {
    /// Maximum number of concurrent lookups and response streams, combined.
    pub concurrent: usize,
    /// Token bucket capacity and refill per minute for each peer address.
    pub requests_per_minute: u32,
}

impl Default for PackLimits {
    fn default() -> Self {
        Self {
            concurrent: 16,
            requests_per_minute: 120,
        }
    }
}

/// Serve `GET` and `HEAD` at `/packs/{digest}.zip`. Install socket connect
/// info on the listener for per-client budgets. Requests without it share one
/// budget. Forwarding headers are never trusted to identify the peer.
pub fn router(host: PackHost, limits: PackLimits) -> Router {
    let downloads = Downloads::new(host, limits);
    Router::new()
        .route("/packs", get(download))
        .route("/packs/", get(download))
        .route("/packs/{*entry}", get(download))
        .with_state(Arc::new(downloads))
}

struct Downloads {
    host: PackHost,
    slots: Arc<Semaphore>,
    clients: Mutex<Clients<Option<IpAddr>>>,
}

impl Downloads {
    fn new(host: PackHost, limits: PackLimits) -> Self {
        Self {
            host,
            slots: Arc::new(Semaphore::new(
                limits.concurrent.min(Semaphore::MAX_PERMITS),
            )),
            clients: Mutex::new(Clients::new(limits.requests_per_minute)),
        }
    }
}

/// Token buckets of the public routes, one per key.
pub(crate) struct Clients<K> {
    buckets: HashMap<K, Bucket>,
    /// Shared by every new key while the table is full.
    overflow: Bucket,
    sweep: Instant,
    capacity: f64,
}

struct Bucket {
    last: Instant,
    tokens: f64,
}

impl Bucket {
    fn take(&mut self, capacity: f64, now: Instant) -> bool {
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * capacity / 60.0).min(capacity);
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// The key of a client's budget: an IPv4 address, or the /64 of an IPv6
/// address, because one IPv6 host can use every address of its /64.
pub(crate) fn source(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6((ip.to_bits() >> 64 << 64).into()),
        ip => ip,
    }
}

impl<K: Eq + Hash> Clients<K> {
    /// Capacity and refill per minute of each bucket.
    pub(crate) fn new(per_minute: u32) -> Self {
        let (now, capacity) = (Instant::now(), f64::from(per_minute));
        Self {
            buckets: HashMap::new(),
            overflow: Bucket {
                last: now,
                tokens: capacity,
            },
            sweep: now,
            capacity,
        }
    }

    pub(crate) fn admit(&mut self, peer: K, now: Instant) -> bool {
        // A public endpoint must cap the table even under address churn.
        const MAX_CLIENTS: usize = 16_384;
        if now >= self.sweep {
            self.buckets
                .retain(|_, bucket| now.duration_since(bucket.last) < Duration::from_secs(60));
            self.sweep = now + Duration::from_secs(5);
        }
        if self.buckets.len() >= MAX_CLIENTS && !self.buckets.contains_key(&peer) {
            return self.overflow.take(self.capacity, now);
        }
        let bucket = self.buckets.entry(peer).or_insert(Bucket {
            last: now,
            tokens: self.capacity,
        });
        bucket.take(self.capacity, now)
    }
}

fn unavailable(status: StatusCode) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

async fn download(State(state): State<Arc<Downloads>>, request: Request) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| source(peer.0.ip()));
    if !state
        .clients
        .lock()
        .is_ok_and(|mut clients| clients.admit(peer, Instant::now()))
    {
        return unavailable(StatusCode::TOO_MANY_REQUESTS);
    }
    // Parse the raw path to keep encoded aliases, bad UTF-8 and traversal
    // attempts indistinguishable from an unpublished digest.
    let Some(digest) = request
        .uri()
        .path()
        .strip_prefix("/packs/")
        .and_then(|path| path.strip_suffix(".zip"))
        .and_then(|hex| hex.parse::<BlobId>().ok())
    else {
        return unavailable(StatusCode::NOT_FOUND);
    };
    let Ok(permit) = state.slots.clone().try_acquire_owned() else {
        return unavailable(StatusCode::SERVICE_UNAVAILABLE);
    };
    let host = state.host.clone();
    // A disconnected caller can drop this future while blocking work is
    // still running. Keep the permit with that work, then with the body.
    let opened = spawn_blocking(move || (host.open(digest), permit)).await;
    let (reader, permit) = match opened {
        Ok((Ok(Some(reader)), permit)) => (reader, permit),
        Ok((Ok(None), _)) => return unavailable(StatusCode::NOT_FOUND),
        _ => return unavailable(StatusCode::SERVICE_UNAVAILABLE),
    };
    let etag = format!("\"{digest}\"");
    let headers = request.headers();
    let response = Builder::new()
        .header(header::ETAG, &etag)
        .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
        .header(header::ACCEPT_RANGES, "bytes");
    if headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
    {
        // Axum would infer a zero Content-Length from the empty body.
        // A 304 length must match the selected representation.
        return finish(
            response
                .status(StatusCode::NOT_MODIFIED)
                .header(header::CONTENT_LENGTH, reader.len()),
            Body::empty(),
        );
    }

    let size = reader.len();
    let response = response.header(header::CONTENT_TYPE, "application/zip");
    if request.method() == Method::HEAD {
        return finish(response.header(header::CONTENT_LENGTH, size), Body::empty());
    }
    let (response, span) = match requested_range(headers, &etag, size) {
        Ok(None) => (response, 0..size),
        Ok(Some(span)) => (
            response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {}-{}/{size}", span.start, span.end - 1),
            ),
            span,
        ),
        Err(()) => {
            return finish(
                Builder::new()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CACHE_CONTROL, "no-store")
                    .header(header::CONTENT_RANGE, format!("bytes */{size}")),
                Body::empty(),
            );
        }
    };
    finish(
        response.header(header::CONTENT_LENGTH, span.end - span.start),
        stream_pack(reader, permit, span),
    )
}

fn finish(response: Builder, body: Body) -> Response {
    response
        .body(body)
        .unwrap_or_else(|_| unavailable(StatusCode::INTERNAL_SERVER_ERROR))
}

// Single byte ranges only. Ignore unsupported units, multipart requests and
// stale If-Range validators by sending the entire representation.
fn requested_range(headers: &HeaderMap, etag: &str, size: u64) -> Result<Option<Range<u64>>, ()> {
    let mut ranges = headers.get_all(header::RANGE).iter();
    let Some(range) = ranges.next() else {
        return Ok(None);
    };
    if ranges.next().is_some()
        || headers
            .get_all(header::IF_RANGE)
            .iter()
            .any(|tag| tag != etag)
    {
        return Ok(None);
    }
    let (unit, spec) = range.to_str().map_err(|_| ())?.split_once('=').ok_or(())?;
    if !unit.eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return Ok(None);
    }
    let (first, last) = spec.trim().split_once('-').ok_or(())?;
    let span = match (first, last) {
        ("", suffix) => size.saturating_sub(decimal(suffix)?)..size,
        (start, "") => decimal(start)?..size,
        (start, end) => decimal(start)?..decimal(end)?.saturating_add(1).min(size),
    };
    if span.is_empty() {
        return Err(());
    }
    Ok(Some(span))
}

fn decimal(value: &str) -> Result<u64, ()> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    // Oversized ends and suffixes still cover the end of the representation.
    Ok(value.parse().unwrap_or(u64::MAX))
}

fn stream_pack(reader: PackReader, permit: OwnedSemaphorePermit, span: Range<u64>) -> Body {
    Body::from_stream(stream::try_unfold(
        (reader, permit, span),
        |(reader, permit, span)| async move {
            if span.is_empty() {
                return Ok(None);
            }
            let count = (span.end - span.start).min(CHUNK_SIZE as u64) as usize;
            let failed = || io::Error::other("pack read failed");
            let (bytes, reader, permit) =
                spawn_blocking(move || (reader.read_chunk(span.start, count), reader, permit))
                    .await
                    .map_err(|_| failed())?;
            let bytes = bytes.map_err(|_| failed())?;
            if bytes.is_empty() || bytes.len() > count {
                return Err(failed());
            }
            let rest = (span.start + bytes.len() as u64)..span.end;
            Ok(Some((bytes, (reader, permit, rest))))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_budget_refills_gradually_and_expires_idle_peers() {
        let start = Instant::now();
        let mut clients = Clients::new(2);
        assert!(clients.admit(None, start));
        assert!(clients.admit(None, start));
        assert!(!clients.admit(None, start + Duration::from_secs(15)));
        assert!(clients.admit(None, start + Duration::from_secs(30)));
        assert!(!clients.admit(None, start + Duration::from_secs(30)));
        let peer = Some(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST));
        assert!(clients.admit(peer, start + Duration::from_secs(90)));
        assert!(!clients.buckets.contains_key(&None));
    }

    #[test]
    fn ipv6_counts_per_subnet_and_a_full_table_shares_one_budget() {
        let key = |ip: &str| source(ip.parse().unwrap());
        assert_eq!(key("2001:db8:0:1::1"), key("2001:db8:0:1:ffff::2"));
        assert_ne!(key("2001:db8:0:1::1"), key("2001:db8:0:2::1"));
        assert_ne!(key("192.0.2.1"), key("192.0.2.2"));
        assert_eq!(key("::ffff:192.0.2.1"), key("192.0.2.1"));

        let start = Instant::now();
        let mut clients = Clients::new(2);
        for n in 0..16_384 {
            assert!(clients.admit(n, start));
        }
        // New clients share two requests; a known one keeps its own budget.
        assert!(clients.admit(20_000, start));
        assert!(clients.admit(20_001, start));
        assert!(!clients.admit(20_002, start));
        assert!(clients.admit(7, start));
        assert!(clients.admit(20_002, start + Duration::from_secs(30)));
        assert_eq!(clients.buckets.len(), 16_384);
    }
}
