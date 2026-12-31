//! Bedrock's direct HTTP signaling and WebRTC transport for the Atoll proxy.
//!
//! Adapted from Pumpkin-MC/Pumpkin (GPL-3.0-only), vendored at d93303e,
//! crates/pumpkin-core/src/net/bedrock/nethernet. The proxy uses WebRTC's
//! authenticated UDP mux and owns no worlds, accounts or admission policy.
//! See <https://mojang.github.io/bedrock-protocol-docs/guides/nether-net-onboarding-guide/>.

mod attempt;
mod gate;
mod identity;
mod session;

use std::{
    collections::VecDeque,
    convert::Infallible,
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::Incoming,
    header::{CONTENT_TYPE, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use p384::ecdsa::SigningKey;
use tokio::{
    net::TcpListener,
    sync::{Notify, Semaphore},
    task::spawn_blocking,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use webrtc::peer_connection::{
    crypto::{self, RTCCryptoProvider},
    transport::udp_mux::{UDPMux, UDPMuxDefault},
};

pub use attempt::{Attempt, Report, Reporter};
use gate::{Gate, Permit};
pub use session::Session;

const MAX_OFFER_BYTES: usize = 128 * 1024;
const SIGNAL_DEADLINE: Duration = Duration::from_secs(10);
const CHANNEL_DEADLINE: Duration = Duration::from_secs(30);

/// Verify a GameServerToken and return its uncompressed SEC1 P-384 key.
/// Runs on a blocking worker. Only loopback test listeners may skip trust checks.
pub type VerifyToken = dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync;

/// Parameters for one public address.
pub struct Config {
    /// The same port is reserved on TCP and UDP, including for port zero.
    pub address: SocketAddr,
    /// PKCS#8 operator identity. Keep this file when moving or restoring the proxy.
    pub identity_key: PathBuf,
    /// Advertise this IP instead of local ICE addresses behind a port forward.
    pub external_ip: Option<IpAddr>,
    /// Require a signed identity in the offer. Mandatory outside loopback.
    pub online: bool,
    /// The same token verifier used by the game login.
    pub verify_token: Arc<VerifyToken>,
    /// Cheap, live server-list snapshot.
    pub status: Arc<dyn Fn() -> Status + Send + Sync>,
}

/// Fields returned by the capability check before the client joins.
pub struct Status {
    /// Server list message.
    pub name: String,
    /// Display name of the starting world.
    pub level: String,
    /// Current network population.
    pub players: u32,
    /// Advertised capacity.
    pub max_players: u32,
    /// Supported Bedrock network version.
    pub protocol: u32,
    /// Supported Bedrock game version.
    pub version: String,
}

/// Owns the public sockets. Dropping it closes all sessions.
/// To let existing players finish first, call [Self::drain] and retain the handle.
pub struct Listener {
    address: SocketAddr,
    state: Arc<State>,
    retired: bool,
    http: tokio::task::JoinHandle<()>,
}

// Peers hold the UDP port until their last WebRTC route has closed. A new
// listener for the same address can share it without inheriting admission.
struct Socket(Arc<UDPMuxDefault>, Arc<Notify>);

impl Drop for Socket {
    fn drop(&mut self) {
        self.0.close();
        self.1.notify_one();
    }
}

/// One proxy's live UDP routes. Weak entries never keep a port open.
pub struct SocketPool {
    sockets: Vec<(SocketAddr, Weak<Socket>)>,
    released: Arc<Notify>,
    reporter: Option<Reporter>,
    peers: Arc<Semaphore>,
}

impl Default for SocketPool {
    fn default() -> Self {
        Self::for_connections(512)
    }
}

impl SocketPool {
    /// Budget live peers plus one burst of offers and closing peers. Share
    /// this across listener replacements so rebinding cannot bypass it.
    pub fn for_connections(limit: usize) -> Self {
        let capacity = limit
            .saturating_add(gate::MAX_PENDING)
            .min(Semaphore::MAX_PERMITS);
        Self {
            sockets: Vec::new(),
            released: Arc::default(),
            reporter: None,
            peers: Arc::new(Semaphore::new(capacity)),
        }
    }

    /// Observe actual joins on future listeners. Server list pings are excluded.
    pub fn observe(&mut self, reporter: Reporter) {
        self.reporter = Some(reporter);
    }

    /// Wait until retired listeners and their last closing peers release
    /// every route. Only the pool owner waits, and it cannot bind meanwhile.
    pub async fn wait_until_idle(&mut self) {
        while self
            .sockets
            .iter()
            .any(|(_, socket)| socket.strong_count() != 0)
        {
            self.released.notified().await;
        }
    }
}

struct State {
    peers: Arc<Semaphore>,
    reporter: Option<Reporter>,
    config: Config,
    key: SigningKey,
    mux: Arc<Socket>,
    crypto: Arc<dyn RTCCryptoProvider>,
    incoming: Mutex<VecDeque<Pending>>,
    ready: Notify,
    drain: CancellationToken,
    stop: CancellationToken,
}

struct Pending {
    session: Session,
    address: SocketAddr,
    _permit: Arc<Permit>,
}

impl Listener {
    /// Reserve TCP and UDP together and load the persistent signing key.
    pub async fn bind(config: Config) -> io::Result<Self> {
        Self::bind_in(config, &mut SocketPool::default()).await
    }

    /// Open a new signaling endpoint while older players can finish playing.
    pub async fn bind_in(config: Config, pool: &mut SocketPool) -> io::Result<Self> {
        if !config.online && !config.address.ip().to_canonical().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Offline Bedrock requires loopback",
            ));
        }
        let tcp = TcpListener::bind(config.address).await?;
        let address = tcp.local_addr()?;
        let runtime = webrtc::runtime::default_runtime()
            .ok_or_else(|| io::Error::other("WebRTC runtime is unavailable"))?;
        let crypto = crypto::default_provider()
            .map_err(|_| io::Error::other("WebRTC crypto is unavailable"))?;
        let path = config.identity_key.clone();
        let key = spawn_blocking(move || identity::load_key(&path))
            .await
            .map_err(io::Error::other)??;
        pool.sockets.retain(|(_, socket)| socket.strong_count() > 0);
        let mux = match pool
            .sockets
            .iter()
            .find(|(bound, _)| *bound == address)
            .and_then(|(_, socket)| socket.upgrade())
        {
            Some(socket) => socket,
            None => {
                let socket = UdpSocket::bind(address)?;
                let mux = Arc::new(Socket(
                    UDPMuxDefault::new(runtime, socket, crypto.clone())?,
                    pool.released.clone(),
                ));
                pool.sockets.push((address, Arc::downgrade(&mux)));
                mux
            }
        };
        let stop = CancellationToken::new();
        let state = Arc::new(State {
            peers: pool.peers.clone(),
            reporter: pool.reporter.clone(),
            config,
            key,
            mux,
            crypto,
            incoming: Mutex::default(),
            ready: Notify::new(),
            drain: stop.child_token(),
            stop,
        });
        let http = tokio::spawn(serve(tcp, state.clone()));
        Ok(Self {
            address,
            state,
            retired: false,
            http,
        })
    }

    /// The shared TCP and UDP address.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Return a peer only after both channels are open. Returns None on drain.
    pub async fn accept(&self) -> Option<(Arc<Session>, SocketAddr)> {
        loop {
            let ready = self.state.ready.notified();
            {
                let mut queue = self
                    .state
                    .incoming
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if self.state.drain.is_cancelled() {
                    return None;
                }
                while let Some(pending) = queue.pop_front() {
                    if !pending.session.is_closed() {
                        return Some((Arc::new(pending.session), pending.address));
                    }
                }
            }
            tokio::select! {
                () = self.state.drain.cancelled() => return None,
                () = ready => {}
            }
        }
    }

    /// Stop new joins, including outstanding offers. Keep accepted peers alive.
    pub fn drain(&self) {
        self.state.drain.cancel();
        self.state
            .incoming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Close signaling and abandon incomplete offers. Return once TCP can be
    /// rebound. Existing players release the shared UDP port on disconnect.
    pub async fn retire(mut self) {
        self.retired = true;
        self.drain();
        let _ = (&mut self.http).await;
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.drain();
        if !self.retired {
            self.state.stop.cancel();
        }
    }
}

async fn serve(tcp: TcpListener, state: Arc<State>) {
    let gate = Arc::new(Gate::default());
    loop {
        let accepted = tokio::select! {
            biased;
            () = state.drain.cancelled() => return,
            result = tcp.accept() => result,
        };
        let Ok((stream, address)) = accepted else {
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Some(permit) = gate.admit(address.ip()) else {
            continue;
        };
        let Ok(local) = stream.local_addr() else {
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let service = service_fn(|request| {
                handle(state.clone(), permit.clone(), address, local, request)
            });
            let connection = http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(stream), service);
            tokio::select! {
                () = state.drain.cancelled() => {}
                _ = timeout(SIGNAL_DEADLINE, connection) => {}
            }
        });
    }
}

#[derive(Debug, thiserror::Error)]
enum OfferError {
    #[error("Invalid Bedrock sign-in.")]
    Identity,
    #[error("Invalid connection request.")]
    Description,
    #[error("The server could not sign its answer.")]
    Sign,
    #[error("The server is busy.")]
    Unavailable,
}

async fn handle(
    state: Arc<State>,
    permit: Arc<Permit>,
    address: SocketAddr,
    local: SocketAddr,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = request.uri().path();
    let mut response = if request.method() == Method::GET
        && matches!(
            path,
            "/v1/join" | "/join" | "/v1/ping" | "/ping" | "/status"
        ) {
        let status = (state.config.status)();
        let body = serde_json::json!({
            "name": status.name, "level": status.level,
            "players": status.players, "maxPlayers": status.max_players,
            "protocol": status.protocol, "version": status.version, "gameType": 2,
        });
        reply(StatusCode::OK, "application/json", body.to_string())
    } else if request.method() == Method::POST
        && path
            .strip_prefix("/v1/join/")
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        let attempt = Attempt::new(state.reporter.clone(), permit.started);
        attempt.mark("request", "The connection offer did not finish.");
        match offer(
            state,
            permit,
            address,
            local,
            request.into_body(),
            attempt.clone(),
        )
        .await
        {
            Ok(answer) => reply(StatusCode::OK, "application/sdp", answer),
            Err(error) => {
                attempt.finish(Some(match error {
                    OfferError::Identity => "Could not verify the Bedrock connection offer.",
                    OfferError::Description => "Minecraft sent an invalid connection offer.",
                    OfferError::Sign => "The server could not sign its answer.",
                    OfferError::Unavailable => "The server could not open a game connection.",
                }));
                let status = match error {
                    OfferError::Identity => StatusCode::UNAUTHORIZED,
                    OfferError::Description => StatusCode::BAD_REQUEST,
                    OfferError::Sign | OfferError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
                };
                reply(status, "text/plain", error.to_string())
            }
        }
    } else {
        reply(StatusCode::NOT_FOUND, "text/plain", String::new())
    };
    response.headers_mut().insert(
        hyper::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

fn reply(status: StatusCode, content_type: &'static str, text: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(text)));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

async fn offer(
    state: Arc<State>,
    permit: Arc<Permit>,
    address: SocketAddr,
    local: SocketAddr,
    body: Incoming,
    attempt: Attempt,
) -> Result<String, OfferError> {
    let bytes = Limited::new(body, MAX_OFFER_BYTES)
        .collect()
        .await
        .map_err(|_| OfferError::Description)?
        .to_bytes();
    let auth = state.clone();
    let budget = permit.clone();
    let (description, key) = spawn_blocking(move || {
        let _budget = budget;
        let text = std::str::from_utf8(&bytes).map_err(|_| OfferError::Description)?;
        identity::authenticate(text, auth.config.online, auth.config.verify_token.as_ref())
    })
    .await
    .map_err(|_| OfferError::Unavailable)??;
    attempt.mark("offer", "The server did not finish answering the offer.");
    let (session, answer) = Box::pin(Session::negotiate(
        &state,
        local,
        description,
        key,
        attempt.clone(),
    ))
    .await?;
    let signer = state.clone();
    let budget = permit.clone();
    let signed = spawn_blocking(move || {
        let _budget = budget;
        identity::signed_answer(&answer, &signer.key)
    })
    .await
    .map_err(|_| OfferError::Unavailable)??;
    attempt.mark(
        "answer",
        "No connection followed the offer, so check UDP and the trust prompt.",
    );
    tokio::spawn(wait_for_channels(
        state,
        Pending {
            session,
            address,
            _permit: permit,
        },
    ));
    Ok(signed)
}

async fn wait_for_channels(state: Arc<State>, pending: Pending) {
    tokio::select! {
        () = state.drain.cancelled() => {
            pending.session.attempt().finish(Some("Bedrock access closed during the connection."));
            return;
        }
        result = timeout(CHANNEL_DEADLINE, pending.session.ready()) => {
            if !matches!(result, Ok(true)) {
                return;
            }
        }
    }
    pending.session.attempt().mark(
        "connection",
        "Minecraft did not send its network settings request.",
    );
    let mut queue = state
        .incoming
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !state.drain.is_cancelled() {
        queue.push_back(pending);
        state.ready.notify_waiters();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
