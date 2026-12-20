//! Tokio edge listener for the pinned Java protocol. Authentication terminates
//! here. A backend must request signed Velocity forwarding before login succeeds.
//!
//! Construct a [`Proxy`] with a [`BackendDirectory`] and a [`SessionVerifier`].
//! The standalone binary uses [`StaticDirectory`] and [`MojangVerifier`].

mod auth;
mod commands;
mod config;
mod configuration;
mod control;
mod directory;
mod forwarding;
mod metrics;
mod placement;
pub mod sanctions;
mod session;
mod transport;
mod waiting;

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
use atoll_types::moderation::Check;
use atoll_wire::{
    PROTOCOL_VERSION, WireError,
    edge::{self, Intent},
    exchange::SessionExchange,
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
pub use control::{SwitchError, SwitchHandle};
pub use directory::{
    Backend, BackendDirectory, DirectoryPublisher, LiveDirectory, Snapshot, StaticDirectory,
};
use metrics::Metrics;
use session::Session;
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
    /// A backend refused this login. The reason is for the client only.
    #[error("backend refused login")]
    Refused(String),
    /// The effective admission policy refused this connection.
    #[error("admission denied")]
    Denied,
    /// Literal player-facing policy response. Never include it in diagnostics.
    #[error("sanction policy denied access")]
    Restricted(String),
    /// Local enforcement storage unavailable.
    #[error("sanction cache unavailable")]
    Cache,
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

    /// Opt in to admission without a backend. Existing policies fail closed
    /// until they can provide an effective network decision for limbo.
    fn subscribe_limbo(&self, _player: Uuid) -> Option<Admission<'_>> {
        None
    }
}

/// One listener's state. Dropping its [`Proxy::serve`] future cancels its connections.
pub struct Proxy {
    config: ProxyConfig,
    secret: String,
    directory: Arc<dyn BackendDirectory>,
    verifier: Arc<dyn SessionVerifier>,
    policy: Option<Arc<dyn AdmissionPolicy>>,
    sanctions: Option<sanctions::Edge>,
    rsa: Option<RsaKeys>,
    metrics: Metrics,
    online: AtomicU32,
    switches: SwitchHandle,
    waiting: Mutex<Vec<Uuid>>,
    // Local pressure only. Cross-proxy reservations belong to atoll-routing.
    assigned: Mutex<HashMap<(String, u64), u32>>,
}

struct Assignment<'a> {
    gate: sanctions::Gate,
    proxy: &'a Proxy,
    backend: Backend,
    index: usize,
}

struct Online<'a>(&'a AtomicU32);

impl Drop for Online<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

impl Drop for Assignment<'_> {
    fn drop(&mut self) {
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
            sanctions: None,
            rsa,
            metrics: Metrics::new()?,
            online: AtomicU32::new(0),
            switches: SwitchHandle::default(),
            waiting: Mutex::default(),
            assigned: Mutex::default(),
        })
    }

    /// Install an effective-policy source before accepting logins.
    #[must_use]
    pub fn with_policy(mut self, policy: Arc<dyn AdmissionPolicy>) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Obtain the listener's trusted control handle before starting it.
    pub fn switches(&self) -> SwitchHandle {
        self.switches.clone()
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

    async fn assign_from(
        &self,
        start: usize,
        identity: Option<&sanctions::Identity>,
        action: Check,
        eligible: impl Fn(&Backend) -> bool,
    ) -> Result<Assignment<'_>, ProxyError> {
        let view = self.directory.snapshot();
        let entries = view.backends();
        let start = start.min(entries.len());
        let mut failure = ProxyError::Backend;
        for index in (start..entries.len()).chain(0..start) {
            let b = &entries[index];
            if !eligible(b) {
                continue;
            }
            let gate = sanctions::Gate::new(identity, Some(b), action.clone());
            if let Err(error) = gate.verify().await {
                // Denied groups consume neither capacity nor the retry budget.
                failure = error;
                continue;
            }
            let mut assigned = self
                .assigned
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = (b.replica.clone(), b.generation);
            let count = assigned.get(&key).copied().unwrap_or_default();
            if b.available(count) {
                assigned.insert(key, count + 1);
                return Ok(Assignment {
                    gate,
                    proxy: self,
                    backend: b.clone(),
                    index,
                });
            }
        }
        Err(failure)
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
                && b.group == selected.group
                && b.instance == selected.instance
                && b.lobby == selected.lobby
                && b.release == selected.release
                && b.available(others)
        })
    }

    async fn connection(&self, socket: TcpStream, ip: IpAddr) -> Result<(), ProxyError> {
        let started = Instant::now();
        let client = Link::new(socket, Side::Client, &self.metrics.client)?;
        let limit = Duration::from_millis(self.config.login_timeout_ms);
        let Some(session) = timeout(limit, self.login(client, ip))
            .await
            .map_err(|_| ProxyError::Timeout)??
        else {
            return Ok(());
        };
        self.online.fetch_add(1, Relaxed);
        let _online = Online(&self.online);
        self.metrics.joined(started.elapsed());
        match session.run().await {
            Err(ProxyError::Wire(WireError::Io(e))) if e.kind() == io::ErrorKind::UnexpectedEof => {
                Ok(())
            }
            other => other,
        }
    }

    async fn login<'a>(
        &'a self,
        mut client: Link,
        ip: IpAddr,
    ) -> Result<Option<Session<'a>>, ProxyError> {
        let intent = edge::handshake(&client.receive().await?)?;
        match intent {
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
            Intent::Login(PROTOCOL_VERSION) | Intent::Transfer(PROTOCOL_VERSION) => {
                client.transition(Phase::Login)?
            }
            Intent::Login(_) | Intent::Transfer(_) => {
                client.send(edge::incompatible_version()?).await?;
                return Err(ProxyError::Version);
            }
        }

        let profile = match self.authenticate(&mut client).await {
            Ok(profile) => profile,
            Err(error) => {
                client
                    .send(edge::login_disconnect("Authentication failed")?)
                    .await?;
                return Err(error);
            }
        };
        let prepared = async {
            let mut registration = self.switches.register(&profile)?;
            if let Some(edge) = &self.sanctions {
                registration.identity = Some(
                    edge.login(&profile, ip, matches!(intent, Intent::Transfer(_)))
                        .await?,
                );
            }
            let target = self
                .initial(&profile, ip, registration.identity.as_ref())
                .await?;
            Ok::<_, ProxyError>((registration, target))
        }
        .await;
        let (registration, (mut target, success)) = match prepared {
            Ok(active) => active,
            Err(error) => {
                let reason = match &error {
                    ProxyError::Denied => "Access denied",
                    ProxyError::Refused(reason) | ProxyError::Restricted(reason) => reason,
                    _ => "Backend unavailable",
                };
                client.send(edge::login_disconnect(reason)?).await?;
                return Err(error);
            }
        };
        let client = tokio::select! {
            biased;
            () = revoked(&mut target.admission) => return Err(ProxyError::Denied),
            result = async {
                let threshold = self.config.compression_threshold;
                if threshold >= 0 {
                    client.send(edge::set_compression(threshold)?).await?;
                }
                client.send(success).await?;
                client.acknowledge(usize::try_from(threshold).ok()).await
            } => result?,
        };
        Ok(Some(
            Session::start(self, client, profile, ip, registration, target).await?,
        ))
    }

    async fn authenticate(&self, client: &mut Link) -> Result<Profile, ProxyError> {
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
}

async fn revoked(access: &mut Option<watch::Receiver<bool>>) {
    if let Some(decision) = access {
        // A closed channel and an explicit revocation both fail closed.
        let _ = decision.wait_for(|allowed| !*allowed).await;
    } else {
        std::future::pending().await
    }
}
