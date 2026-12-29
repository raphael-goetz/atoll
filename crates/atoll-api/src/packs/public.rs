//! A listener for players on other computers. It serves published packs and
//! nothing else, and it assumes that anybody on the internet talks to it: one
//! request per connection, and every connection ends by itself.

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, ready},
    time::Duration,
};

use atoll_pack::host::PackHost;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
    serve::{Listener, ListenerExt},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, Sleep, sleep, sleep_until},
};

use super::{Downloads, PackLimits, download, source, unavailable};

/// What a client sends first to speak HTTP/2 without asking. It could then
/// start any number of downloads in one connection, and the limits here count
/// connections.
const HTTP2: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Budgets of the pack listener that strangers can reach.
#[derive(Clone, Copy, Debug)]
pub struct PublicLimits {
    /// Connections open at once. Further ones wait until one of them ends.
    pub connections: usize,
    /// Connections open at once from one address. Further ones are closed.
    pub per_address: usize,
    /// Bytes a client may send, which holds one request without a body.
    pub request_bytes: usize,
    /// Time for the whole request, up to the first byte of the answer.
    pub request_time: Duration,
    /// Time for each `piece` of the answer after its first byte. A client that
    /// takes less has stopped, or only holds the place.
    pub stall: Duration,
    /// Bytes of the answer that a client has to take in this time.
    pub piece: usize,
    /// Time for the whole connection, however steadily the client reads.
    pub lifetime: Duration,
    /// Requests per minute for each address.
    pub requests_per_minute: u32,
}

impl Default for PublicLimits {
    fn default() -> Self {
        Self {
            connections: 64,
            per_address: 8,
            request_bytes: 16 * 1024,
            request_time: Duration::from_secs(10),
            stall: Duration::from_secs(20),
            // Slower than this, no pack arrives before the proxy gives up.
            piece: 256 * 1024,
            lifetime: Duration::from_secs(300),
            // Clients keep a pack, so one house needs few of them.
            requests_per_minute: 20,
        }
    }
}

/// Answer `GET` and `HEAD` for published packs on `listener` until the process
/// ends. Which packs those are is decided by the same code as on the
/// management listener. There is no other route.
pub async fn serve(listener: TcpListener, host: PackHost, limits: PublicLimits) -> io::Result<()> {
    let downloads = Downloads::new(
        host,
        PackLimits {
            // One request per connection, so the connections are the limit.
            concurrent: limits.connections,
            requests_per_minute: limits.requests_per_minute,
        },
    );
    let router = Router::new()
        .fallback(only_packs)
        .with_state(Arc::new(downloads));
    let door = Door {
        listener,
        limits,
        slots: Arc::new(Semaphore::new(
            limits.connections.min(Semaphore::MAX_PERMITS),
        )),
        visitors: Arc::default(),
    };
    axum::serve(
        // The tap changes nothing. Axum passes on the peer of a tapped listener.
        door.tap_io(|_| {}),
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

async fn only_packs(state: State<Arc<Downloads>>, request: Request) -> Response {
    let mut response = if matches!(*request.method(), Method::GET | Method::HEAD) {
        download(state, request).await
    } else {
        let mut response = unavailable(StatusCode::METHOD_NOT_ALLOWED);
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        response
    };
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

struct Door {
    listener: TcpListener,
    limits: PublicLimits,
    slots: Arc<Semaphore>,
    visitors: Visitors,
}

/// Open connections per address, with the keys of the request budget.
type Visitors = Arc<Mutex<HashMap<IpAddr, usize>>>;

/// One connection's place among those of its address.
struct Place {
    visitors: Visitors,
    address: IpAddr,
}

impl Place {
    fn take(visitors: &Visitors, address: IpAddr, limit: usize) -> Option<Self> {
        let mut open = visitors.lock().unwrap_or_else(PoisonError::into_inner);
        let count = open.get(&address).copied().unwrap_or_default();
        if count >= limit {
            return None;
        }
        open.insert(address, count + 1);
        Some(Self {
            visitors: visitors.clone(),
            address,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut open = self.visitors.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = open.get_mut(&self.address) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.address);
            }
        }
    }
}

impl Listener for Door {
    type Io = Visit;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Visit, SocketAddr) {
        loop {
            // Wait for a free slot before taking a connection from the
            // system's queue, so that players in a rush only wait.
            let Ok(slot) = self.slots.clone().acquire_owned().await else {
                // Nobody closes the semaphore.
                std::future::pending::<()>().await;
                continue;
            };
            let (stream, peer) = match TcpListener::accept(&self.listener).await {
                Ok(accepted) => accepted,
                Err(_) => {
                    // Out of files, or the client has gone. Never spin.
                    sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let address = source(peer.ip());
            if let Some(place) = Place::take(&self.visitors, address, self.limits.per_address) {
                return (Visit::new(stream, self.limits, slot, place), peer);
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// A connection that ends when its client is too slow or sends too much.
struct Visit {
    stream: TcpStream,
    limits: PublicLimits,
    /// Bytes the client has sent.
    received: usize,
    /// How many of them, from the first one on, are the start of `HTTP2`.
    preface: usize,
    /// Bytes to take before the alarm moves again. The first byte of the
    /// answer ends the time for the request.
    owed: usize,
    /// The connection ends here even while bytes flow.
    end: Instant,
    /// The next moment by which something must have happened.
    alarm: Pin<Box<Sleep>>,
    _slot: OwnedSemaphorePermit,
    _place: Place,
}

impl Visit {
    fn new(
        stream: TcpStream,
        limits: PublicLimits,
        slot: OwnedSemaphorePermit,
        place: Place,
    ) -> Self {
        let now = Instant::now();
        let end = now + limits.lifetime;
        Self {
            stream,
            limits,
            received: 0,
            preface: 0,
            owed: 1,
            end,
            alarm: Box::pin(sleep_until(end.min(now + limits.request_time))),
            _slot: slot,
            _place: place,
        }
    }

    /// Fails once the alarm has passed. Otherwise the alarm wakes this task.
    fn in_time(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        match self.alarm.as_mut().poll(cx) {
            Poll::Ready(()) => Err(io::ErrorKind::TimedOut.into()),
            Poll::Pending => Ok(()),
        }
    }

    fn sent(&mut self, bytes: usize) {
        self.owed = self.owed.saturating_sub(bytes);
        if self.owed == 0 {
            self.owed = self.limits.piece.max(1);
            let next = self.end.min(Instant::now() + self.limits.stall);
            self.alarm.as_mut().reset(next);
        }
    }

    /// Whether what the client has sent so far is acceptable.
    fn accepts(&mut self, bytes: &[u8]) -> bool {
        if self.preface == self.received {
            let expected = HTTP2[self.preface..].iter();
            self.preface += expected.zip(bytes).take_while(|(a, b)| a == b).count();
        }
        self.received += bytes.len();
        self.preface < HTTP2.len() && self.received <= self.limits.request_bytes
    }
}

impl AsyncRead for Visit {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.in_time(cx)?;
        let before = buffer.filled().len();
        ready!(Pin::new(&mut this.stream).poll_read(cx, buffer))?;
        if !this.accepts(&buffer.filled()[before..]) {
            return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Visit {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.in_time(cx)?;
        let count = ready!(Pin::new(&mut this.stream).poll_write(cx, bytes))?;
        this.sent(count);
        Poll::Ready(Ok(count))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        slices: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.in_time(cx)?;
        let count = ready!(Pin::new(&mut this.stream).poll_write_vectored(cx, slices))?;
        this.sent(count);
        Poll::Ready(Ok(count))
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.in_time(cx)?;
        Pin::new(&mut this.stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.in_time(cx)?;
        Pin::new(&mut this.stream).poll_shutdown(cx)
    }
}
