//! Tokio edge listener for the pinned Java protocol. Authentication terminates
//! here. A backend must request signed Velocity forwarding before login succeeds.
//!
//! Construct a [`Proxy`] with a [`BackendDirectory`] and a [`SessionVerifier`].
//! The standalone binary uses [`StaticDirectory`] and [`MojangVerifier`].

mod auth;
mod config;
mod directory;
mod forwarding;
mod metrics;
mod transport;

use std::{
    collections::HashMap,
    future::Future,
    io,
    net::IpAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

use atoll_observe::{MetricError, Registry};
use atoll_wire::{
    LoginPacket, PROTOCOL_VERSION, WireError, decode_login,
    edge::{self, Intent},
    exchange::SessionExchange,
    serverbound,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::{Instant, timeout},
};
use uuid::Uuid;

use auth::RsaKeys;
pub use auth::{AuthError, MojangVerifier, Profile, Property, SessionVerifier, Verification};
pub use config::ProxyConfig;
pub use directory::{
    Backend, BackendDirectory, DirectoryPublisher, LiveDirectory, Snapshot, StaticDirectory,
};
use metrics::Metrics;
use transport::{Link, Phase, Side};

/// Proxy setup and connection failures. Peer-facing errors are deliberately generic.
#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    /// Invalid local settings or directory data.
    #[error("invalid proxy configuration: {0}")]
    Config(&'static str),
    /// Socket or listener error.
    #[error("proxy transport failed")]
    Io(#[from] io::Error),
    /// Invalid framing, packet, or order.
    #[error("Java protocol error")]
    Wire(#[from] WireError),
    /// Client must use the pinned protocol.
    #[error("unsupported protocol version")]
    Version,
    /// Failed to authenticate this account.
    #[error(transparent)]
    Auth(#[from] AuthError),
    /// No eligible backend, or it failed the forwarding exchange.
    #[error("backend unavailable")]
    Backend,
    /// The effective admission policy refused this connection.
    #[error("admission denied")]
    Denied,
    /// Work or concurrency limit exhausted.
    #[error("connection limit exceeded")]
    Limit,
    /// Login or write deadline expired.
    #[error("connection timed out")]
    Timeout,
    /// Could not register the process-local metrics.
    #[error(transparent)]
    Metrics(#[from] MetricError),
}

/// Asynchronous effective admission decision. The receiver contains the initial
/// decision and changes to it. Losing the policy feed closes the connection.
pub type Admission<'a> = Pin<Box<dyn Future<Output = watch::Receiver<bool>> + Send + 'a>>;

/// Hook for network and destination restrictions. Implementations should combine
/// all active restrictions and keep the result current until the receiver drops.
/// Each login, including a reconnect, gets a fresh evaluation under the deadline.
pub trait AdmissionPolicy: Send + Sync {
    /// Subscribe to this player's effective access for the selected generation.
    fn subscribe<'a>(&'a self, player: Uuid, backend: &'a Backend) -> Admission<'a>;
}

/// One listener's state. Dropping its [`Proxy::serve`] future cancels its connections.
pub struct Proxy {
    config: ProxyConfig,
    secret: String,
    directory: Arc<dyn BackendDirectory>,
    verifier: Arc<dyn SessionVerifier>,
    policy: Option<Arc<dyn AdmissionPolicy>>,
    rsa: Option<RsaKeys>,
    metrics: Metrics,
    online: AtomicU32,
    // Local pressure only. Cross-proxy reservations belong to atoll-routing.
    assigned: Mutex<HashMap<(String, u64), u32>>,
}

struct Assignment<'a> {
    proxy: &'a Proxy,
    backend: Backend,
    admitted: bool,
}

struct Session<'a> {
    backend: Link<'a>,
    assignment: Assignment<'a>,
    admission: Option<watch::Receiver<bool>>,
}

impl Drop for Assignment<'_> {
    fn drop(&mut self) {
        if self.admitted {
            self.proxy.online.fetch_sub(1, Relaxed);
        }
        let mut assigned = self
            .proxy
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (self.backend.replica.clone(), self.backend.generation);
        if let Some(count) = assigned.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                assigned.remove(&key);
            }
        }
    }
}

impl Proxy {
    /// Prepare a listener with injected directory and verification services.
    /// No outbound connections are made during construction.
    pub async fn new(
        config: ProxyConfig,
        secret: String,
        directory: Arc<dyn BackendDirectory>,
        verifier: Arc<dyn SessionVerifier>,
    ) -> Result<Self, ProxyError> {
        config.validate(config.listen)?;
        let secret = config::secret(secret)?;
        let rsa = if config.rsa_compatibility {
            Some(RsaKeys::generate().await?)
        } else {
            None
        };
        Ok(Self {
            config,
            secret,
            directory,
            verifier,
            policy: None,
            rsa,
            metrics: Metrics::new()?,
            online: AtomicU32::new(0),
            assigned: Mutex::default(),
        })
    }

    /// Install an effective-policy source before accepting logins.
    #[must_use]
    pub fn with_policy(mut self, policy: Arc<dyn AdmissionPolicy>) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Local counters and latency histogram for a protected metrics endpoint.
    pub fn metrics(&self) -> Arc<Registry> {
        self.metrics.registry.clone()
    }

    /// Serve an already-bound TCP listener until cancelled or an accept error occurs.
    pub async fn serve(self, listener: TcpListener) -> Result<(), ProxyError> {
        self.config.validate(listener.local_addr()?)?;
        if !self.config.online_mode {
            tracing::warn!(
                "OFFLINE MODE: account ownership is not verified. Local development only"
            );
        }
        if self.rsa.is_some() {
            tracing::warn!(
                "Local RSA compatibility exchange enabled. Stock Java clients require X25519"
            );
        }
        let proxy = Arc::new(self);
        let mut sessions = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                Some(result) = sessions.join_next(), if !sessions.is_empty() => {
                    if result.is_err() { tracing::error!("Proxy connection task failed"); }
                }
                accepted = listener.accept() => {
                    let (socket, peer) = match accepted {
                        Ok(pair) => pair,
                        Err(error) if matches!(error.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied) => return Err(error.into()),
                        Err(error) => {
                            // A transient accept error must not drop established sessions.
                            tracing::warn!(kind = ?error.kind(), "Retrying proxy accept");
                            proxy.metrics.failure(&ProxyError::Io(error));
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                    };
                    proxy.metrics.connections.increment(1);
                    if sessions.len() >= proxy.config.max_connections {
                        proxy.metrics.failure(&ProxyError::Limit);
                        continue;
                    }
                    let owner = proxy.clone();
                    sessions.spawn(async move {
                        if let Err(error) = owner.connection(socket, peer.ip()).await {
                            owner.metrics.failure(&error);
                        }
                    });
                }
            }
        }
    }

    fn assign(&self) -> Result<Assignment<'_>, ProxyError> {
        let view = self.directory.snapshot();
        let mut assigned = self
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for b in view.backends() {
            let key = (b.replica.clone(), b.generation);
            let count = assigned.get(&key).copied().unwrap_or_default();
            if b.available(count) {
                assigned.insert(key, count + 1);
                return Ok(Assignment {
                    proxy: self,
                    backend: b.clone(),
                    admitted: false,
                });
            }
        }
        Err(ProxyError::Backend)
    }

    fn current(&self, selected: &Backend) -> bool {
        let others = self
            .assigned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(selected.replica.clone(), selected.generation))
            .copied()
            .unwrap_or_default()
            .saturating_sub(1);
        self.directory.snapshot().backends().iter().any(|b| {
            b.replica == selected.replica
                && b.generation == selected.generation
                && b.endpoint == selected.endpoint
                && b.available(others)
        })
    }

    async fn connection(&self, socket: TcpStream, ip: IpAddr) -> Result<(), ProxyError> {
        let started = Instant::now();
        let mut client = Link::new(socket, Side::Client, &self.metrics.client)?;
        let limit = Duration::from_millis(self.config.login_timeout_ms);
        let Some(mut session) = timeout(limit, self.login(&mut client, ip))
            .await
            .map_err(|_| ProxyError::Timeout)??
        else {
            return Ok(());
        };
        self.online.fetch_add(1, Relaxed);
        session.assignment.admitted = true;
        self.metrics.joined(started.elapsed());
        let result = tokio::select! {
            biased;
            () = revoked(&mut session.admission) => Err(ProxyError::Denied),
            result = transport::play(&mut client, &mut session.backend) => result,
        };
        match result {
            Err(ProxyError::Wire(WireError::Io(e))) if e.kind() == io::ErrorKind::UnexpectedEof => {
                Ok(())
            }
            other => other,
        }
    }

    async fn login<'a>(
        &'a self,
        client: &mut Link<'a>,
        ip: IpAddr,
    ) -> Result<Option<Session<'a>>, ProxyError> {
        match edge::handshake(&client.receive().await?)? {
            Intent::Status => {
                client.transition(Phase::Status)?;
                let packet = client.receive().await?;
                client
                    .send(edge::status_response(
                        &packet,
                        &self.config.motd,
                        self.online.load(Relaxed),
                        self.config.max_players,
                    )?)
                    .await?;
                let ping = client.receive().await?;
                client.send(edge::pong(&ping)?).await?;
                return Ok(None);
            }
            Intent::Login(PROTOCOL_VERSION) => client.transition(Phase::Login)?,
            Intent::Login(_) => {
                client.send(edge::incompatible_version()?).await?;
                return Err(ProxyError::Version);
            }
        }

        let profile = match self.authenticate(client).await {
            Ok(profile) => profile,
            Err(error) => {
                client
                    .send(edge::login_disconnect("Authentication failed")?)
                    .await?;
                return Err(error);
            }
        };
        let (mut session, success) = match self.attach(&profile, ip).await {
            Ok(active) => active,
            Err(error) => {
                let reason = if matches!(error, ProxyError::Denied) {
                    "Access denied"
                } else {
                    "Backend unavailable"
                };
                client.send(edge::login_disconnect(reason)?).await?;
                return Err(error);
            }
        };

        tokio::select! {
            biased;
            () = revoked(&mut session.admission) => return Err(ProxyError::Denied),
            result = async {
                let threshold = self.config.compression_threshold;
                if threshold >= 0 {
                    client.send(edge::set_compression(threshold)?).await?;
                }
                client.send(success).await?;
                client.acknowledge(usize::try_from(threshold).ok()).await?;
                transport::configure(client, &mut session.backend, || self.current(&session.assignment.backend)).await
            } => result?,
        }
        Ok(Some(session))
    }

    async fn authenticate(&self, client: &mut Link<'_>) -> Result<Profile, ProxyError> {
        let name = edge::login_name(&client.receive().await?)?;
        if !self.config.online_mode {
            return Ok(Profile::offline(&name));
        }

        let keys = if let Some(rsa) = &self.rsa {
            let challenge = RsaKeys::challenge();
            client
                .send(edge::rsa_request(rsa.public_key(), &challenge)?)
                .await?;
            let response = edge::decode_rsa_response(&client.receive().await?)?;
            rsa.finish(challenge, &response.secret, &response.token)
                .await?
        } else {
            let exchange = SessionExchange::new();
            client
                .send(edge::encryption_request(
                    exchange.salt(),
                    exchange.public_key(),
                )?)
                .await?;
            let (key, signature) = edge::decode_encryption_response(&client.receive().await?)?;
            exchange
                .finish(&name, &key, &signature)
                .map_err(|_| AuthError::Encryption)?
        };
        let profile = self.verifier.verify(&name, &keys.server_hash).await?;
        profile.validate(&name)?;
        client.send(edge::apply_encryption()?).await?;
        if client.receive().await? != edge::options_applied()? {
            return Err(AuthError::Encryption.into());
        }
        client.encrypt(&keys)?;
        Ok(profile)
    }

    async fn attach(
        &self,
        profile: &Profile,
        ip: IpAddr,
    ) -> Result<(Session<'_>, Vec<u8>), ProxyError> {
        let assignment = self.assign()?;
        let selected = &assignment.backend;
        let mut admission = match &self.policy {
            None => None,
            Some(policy) => {
                let allowed = policy.subscribe(profile.id, selected).await;
                if !*allowed.borrow() || allowed.has_changed().is_err() {
                    return Err(ProxyError::Denied);
                }
                Some(allowed)
            }
        };
        let (backend, success) = tokio::select! {
            biased;
            () = revoked(&mut admission) => return Err(ProxyError::Denied),
            result = self.forward(selected, profile, ip) => result.map_err(|_| ProxyError::Backend)?,
        };
        Ok((
            Session {
                backend,
                assignment,
                admission,
            },
            success,
        ))
    }

    async fn forward(
        &self,
        selected: &Backend,
        profile: &Profile,
        ip: IpAddr,
    ) -> Result<(Link<'_>, Vec<u8>), ProxyError> {
        if !self.current(selected) {
            return Err(ProxyError::Backend);
        }
        let endpoint = selected.endpoint;
        let socket = TcpStream::connect(endpoint).await?;
        let mut backend = Link::new(socket, Side::Backend, &self.metrics.backend)?;
        backend
            .send(serverbound::login_handshake(
                &endpoint.ip().to_string(),
                endpoint.port(),
                PROTOCOL_VERSION,
            )?)
            .await?;
        backend.transition(Phase::Login)?;
        backend
            .send(serverbound::login_start(&profile.name, profile.id)?)
            .await?;
        let query = backend.receive().await?;
        if !self.current(selected) {
            return Err(ProxyError::Backend);
        }
        backend
            .send(forwarding::answer(
                &query,
                profile,
                ip,
                self.secret.as_bytes(),
            )?)
            .await?;

        let mut success = backend.receive().await?;
        let compression = if let LoginPacket::SetCompression(size) = decode_login(&success)? {
            success = backend.receive().await?;
            Some(size)
        } else {
            None
        };
        edge::adapt_login_success(
            &mut success,
            profile.id,
            &profile.name,
            compression.is_some(),
            self.config.compression_threshold >= 0,
        )?;
        if !self.current(selected) {
            return Err(ProxyError::Backend);
        }
        backend.acknowledge(compression).await?;
        Ok((backend, success))
    }
}

async fn revoked(access: &mut Option<watch::Receiver<bool>>) {
    if let Some(decision) = access {
        // A closed channel and an explicit revocation both fail closed.
        let _ = decision.wait_for(|allowed| !*allowed).await;
    } else {
        std::future::pending().await
    }
}
