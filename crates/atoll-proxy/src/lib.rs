//! Java and optional Bedrock edge listeners. Authentication terminates here.
//! Managed backends verify a signed seat before either edition enters play.
//!
//! Construct a [`Proxy`] with a [`BackendDirectory`] and a [`SessionVerifier`].
//! The standalone binary uses [`StaticDirectory`] and [`MojangVerifier`].

mod auth;
mod bedrock;
mod chat;
mod commands;
mod config;
mod configuration;
pub mod content;
mod control;
mod directory;
mod forwarding;
mod held;
mod metrics;
pub mod packs;
mod placement;
mod routing;
pub mod sanctions;
mod seats;
mod session;
mod transport;
mod waiting;
mod words;

use std::{
    future::Future,
    io,
    net::IpAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

use atoll_control::admission::Authority;
use atoll_observe::{MetricError, Registry};
use atoll_routing::{Purpose, RouteRequest};
use atoll_wire::{
    PROTOCOL_VERSION, WireError,
    edge::{self, Intent},
    exchange::SessionExchange,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::{Instant, timeout_at},
};
use uuid::Uuid;

use auth::RsaKeys;
pub use auth::{AuthError, MojangVerifier, Profile, Property, SessionVerifier, Verification};
pub use bedrock::{BedrockConfig, BedrockListener};
pub use chat::{ChatHandle, GLOBAL, STAFF, with_network_channels};
pub use config::ProxyConfig;
pub use control::{MoveResolver, ResolvedPlayers, SwitchError, SwitchHandle};
pub use directory::{
    Backend, BackendDirectory, DirectoryPublisher, LiveDirectory, Snapshot, StaticDirectory,
};
use metrics::Metrics;
use routing::Assignment;
use seats::Seats;
use session::{Arrival, Session};
use transport::{Link, Phase, Side};
pub use words::{Words, suits};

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
    /// A configured release could not be offered safely.
    #[error("published pack unavailable")]
    PackUnavailable,
    /// A live required pack failed and the viewer must leave the world.
    #[error("pack replacement failed")]
    PackHeld,
    /// Eligible destinations lack seats for the requested party.
    #[error("destination full")]
    Full,
    /// A backend refused this login. The reason is for the client only.
    #[error("backend refused login")]
    Refused(String),
    /// The effective admission policy refused this connection.
    #[error("admission denied")]
    Denied,
    /// Literal player-facing policy response. Never include it in diagnostics.
    #[error("sanction policy denied access")]
    Restricted(sanctions::Refusal),
    /// The authority did not answer, so nobody knows whether this player may
    /// go on. It is not a refusal: ask again.
    #[error("access could not be verified")]
    Unverified,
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

/// Commands that the process around this listener answers itself, such as
/// those of its build worlds. They never reach a backend.
pub trait LocalCommands: Send + Sync + 'static {
    /// Answer a command, given without its slash. `None` leaves it to the
    /// other handlers. The listener drops the future after one quarter of
    /// the login timeout or three seconds, whichever comes first. The command
    /// stays local on timeout. Send later news with [`SwitchHandle::tell`],
    /// and never await a move of the same player here.
    fn run<'a>(
        &'a self,
        player: Uuid,
        command: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;
}

type MatchContext = dyn Fn(Uuid) -> atoll_routing::matchmaking::Facts + Send + Sync;

type RoutingContext = dyn Fn(Uuid) -> RouteRequest + Send + Sync;

/// One listener's state. Dropping its [`Proxy::serve`] future cancels its connections.
pub struct Proxy {
    config: ProxyConfig,
    secret: String,
    directory: Arc<dyn BackendDirectory>,
    routing_context: Option<Arc<RoutingContext>>,
    match_context: Option<Arc<MatchContext>>,
    verifier: Arc<dyn SessionVerifier>,
    policy: Option<Arc<dyn AdmissionPolicy>>,
    packs: Option<Arc<packs::PackConfig>>,
    content: Option<content::LiveContent>,
    sanctions: Option<sanctions::Edge>,
    web_appeals: Option<atoll_moderation::appeals::web::Issuer>,
    chat: Option<Arc<chat::Hub>>,
    rsa: Option<RsaKeys>,
    metrics: Metrics,
    online: AtomicU32,
    switches: SwitchHandle,
    waiting: std::sync::Mutex<u32>,
    waiters: waiting::Waiters,
    seats: Seats,
    /// Seats on engines inside this process, apart from the network's.
    hosted: Seats,
    commands: Option<Arc<dyn LocalCommands>>,
    chunks: atoll_wire::ChunkCache,
}

struct Online<'a>(&'a AtomicU32);

impl Drop for Online<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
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
        let metrics = Metrics::new()?;
        let seats = Seats::new(
            Authority::standalone().with_metrics(metrics.seats.clone()),
            config.max_connections,
        );
        let hosted = Seats::hosted(config.max_connections);
        Ok(Self {
            config,
            secret,
            directory,
            routing_context: None,
            match_context: None,
            verifier,
            policy: None,
            packs: None,
            content: None,
            sanctions: None,
            web_appeals: None,
            chat: None,
            rsa,
            metrics,
            online: AtomicU32::new(0),
            switches: SwitchHandle::default(),
            waiting: std::sync::Mutex::default(),
            waiters: waiting::Waiters::default(),
            seats,
            hosted,
            commands: None,
            chunks: atoll_wire::ChunkCache::default(),
        })
    }

    /// Supply trusted matchmaking facts from an in-process snapshot.
    /// No client-provided rating or latency measurement is accepted.
    #[must_use]
    pub fn with_match_context(
        mut self,
        context: impl Fn(Uuid) -> atoll_routing::matchmaking::Facts + Send + Sync + 'static,
    ) -> Self {
        self.match_context = Some(Arc::new(context));
        self
    }

    /// Answer some commands in this process instead of on a backend.
    #[must_use]
    pub fn with_local_commands(mut self, commands: Arc<dyn LocalCommands>) -> Self {
        self.commands = Some(commands);
        self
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
        let source = self
            .config
            .bedrock
            .clone()
            .map(bedrock::serving::Source::Configured);
        self.serve_listeners(listener, source).await
    }

    /// Serve both editions with one directory, ownership registry and connection limit.
    pub async fn serve_with_bedrock(
        self,
        listener: TcpListener,
        bedrock: BedrockListener,
    ) -> Result<(), ProxyError> {
        if !bedrock.belongs_to(&self) {
            return Err(ProxyError::Config(
                "Bedrock listener belongs to another proxy",
            ));
        }
        self.serve_listeners(listener, Some(bedrock::serving::Source::Fixed(bedrock)))
            .await
    }

    async fn serve_listeners(
        self,
        listener: TcpListener,
        bedrock: Option<bedrock::serving::Source>,
    ) -> Result<(), ProxyError> {
        self.config.validate(listener.local_addr()?)?;
        self.refresh_chat(false).await?;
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
        let capacity = bedrock::Capacity::new(proxy.config.max_connections);
        let refresh = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                proxy.waiters.refresh(&proxy).await;
                proxy.switches.evacuate(&proxy.directory.snapshot());
                if let Err(reason) = proxy.seats.refresh(proxy.switches()).await {
                    tracing::debug!(?reason, "Seat authority refresh or recovery deferred");
                }
                if let Err(reason) = proxy.hosted.refresh(proxy.switches()).await {
                    tracing::debug!(?reason, "Hosted seat recovery deferred");
                }
            }
        };
        tokio::pin!(refresh);
        let (source, mut incoming) = match bedrock {
            Some(source) => {
                let (send, receive) = tokio::sync::mpsc::channel(1);
                (Some((source, send)), Some(receive))
            }
            None => (None, None),
        };
        let admissions = async {
            if let Some((source, send)) = source {
                source.serve(&proxy, send).await;
            }
            std::future::pending::<()>().await
        };
        tokio::pin!(admissions);
        let social = sanctions::social::serve(&proxy);
        tokio::pin!(social);
        let chat = proxy.watch_chat();
        tokio::pin!(chat);
        let observe = sanctions::observe::serve(&proxy);
        tokio::pin!(observe);
        let menus = sanctions::menus::serve(&proxy);
        tokio::pin!(menus);
        let support = sanctions::support::serve(&proxy);
        tokio::pin!(support);
        loop {
            tokio::select! {
                biased;
                () = &mut refresh => return Err(ProxyError::Backend),
                () = &mut admissions => return Err(ProxyError::Backend),
                () = &mut social => return Err(ProxyError::Backend),
                () = &mut chat => return Err(ProxyError::Backend),
                () = &mut observe => return Err(ProxyError::Backend),
                () = &mut menus => return Err(ProxyError::Backend),
                () = &mut support => return Err(ProxyError::Backend),
                Some(result) = sessions.join_next(), if !sessions.is_empty() => {
                    if result.is_err() { tracing::error!("Proxy connection task failed"); }
                }
                Some((session, address, login)) = async {
                    match &mut incoming {
                        Some(incoming) => incoming.recv().await,
                        None => std::future::pending().await,
                    }
                }, if incoming.is_some() => {
                    proxy.metrics.connections.increment(1);
                    let Some(admission) = capacity.bedrock().filter(|_| !proxy.switches.draining()) else {
                        session.attempt().finish(Some("The proxy is full or closing."));
                        proxy.metrics.failure(&ProxyError::Limit);
                        continue;
                    };
                    let owner = proxy.clone();
                    sessions.spawn(async move {
                        if let Err(error) = owner.bedrock_connection(session, address, login, admission).await {
                            owner.metrics.failure(&error);
                        }
                    });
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
                    let Some(admission) = capacity.java() else {
                        proxy.metrics.failure(&ProxyError::Limit);
                        continue;
                    };
                    let owner = proxy.clone();
                    sessions.spawn(async move {
                        let _admission = admission;
                        if let Err(error) = owner.connection(socket, peer.ip()).await {
                            owner.metrics.failure(&error);
                        }
                    });
                }
            }
        }
    }

    async fn connection(&self, socket: TcpStream, ip: IpAddr) -> Result<(), ProxyError> {
        let started = Instant::now();
        let arrived = socket.local_addr()?.ip();
        let client = Link::new(socket, Side::Client, &self.metrics.client)?;
        let limit = Duration::from_millis(self.config.login_timeout_ms);
        // Waiting for the end of an old session moves this deadline.
        let deadline = watch::Sender::new(started + limit);
        // Anybody can open a connection and say nothing. Only a login that has
        // named its player is worth a line in the log.
        let named = AtomicBool::new(false);
        let late = |step: &str| {
            if named.load(Relaxed) {
                tracing::warn!(
                    step,
                    connected_ms = started.elapsed().as_millis(),
                    "A player's join reached its time limit"
                );
            }
        };
        let login = within(
            &deadline,
            self.login(client, (ip, arrived), &deadline, &named),
        )
        .await;
        if matches!(
            login,
            Err(ProxyError::Timeout) | Ok(Err(ProxyError::Timeout))
        ) {
            late("login");
        }
        let Some(configure) = login?? else {
            return Ok(());
        };
        // Only authenticated, admitted clients can spend the additional
        // application budget. Preserve the single deadline on vanilla networks.
        let extra = self
            .packs
            .as_ref()
            .map_or(Duration::ZERO, |packs| packs.timeout);
        let deadline = *deadline.borrow() + extra;
        let session = timeout_at(deadline, configure).await.map_err(|_| {
            late("session");
            ProxyError::Timeout
        })??;
        self.run_session(session, started, deadline).await
    }

    async fn run_session(
        &self,
        mut session: Session<'_>,
        started: Instant,
        deadline: Instant,
    ) -> Result<(), ProxyError> {
        session.begin(deadline).await?;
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
        (ip, arrived): (IpAddr, IpAddr),
        deadline: &watch::Sender<Instant>,
        named: &AtomicBool,
    ) -> Result<Option<impl Future<Output = Result<Session<'a>, ProxyError>>>, ProxyError> {
        let (intent, mut host) = edge::handshake_with_host(&client.receive().await?)?;
        match intent {
            Intent::Status => {
                client.transition(Phase::Status)?;
                let packet = client.receive().await?;
                let online = self
                    .cluster_counts()
                    .map_or_else(|| self.online.load(Relaxed), sanctions::Counts::total);
                edge::status_request(&packet)?;
                let closed = match &self.sanctions {
                    Some(edge) => edge.closed().await,
                    None => false,
                };
                // Content never decides whether there is an answer.
                let response = match self.content_status(closed, online) {
                    Some(answer) => answer.to_vec(),
                    None => edge::status_response(
                        &packet,
                        &if closed {
                            content::closed_motd(&self.config.motd)
                        } else {
                            self.config.motd.clone()
                        },
                        online,
                        self.config.max_players,
                    )?,
                };
                client.send(response).await?;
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
        // Before a transfer replaces the name: this one led the player here.
        let packs = self
            .packs
            .as_ref()
            .and_then(|packs| packs.base_for(&host, ip, arrived));

        let profile = match self.authenticate(&mut client).await {
            Ok(profile) => profile,
            Err(error) => {
                client
                    .send(edge::login_disconnect("Authentication failed")?)
                    .await?;
                return Err(error);
            }
        };
        named.store(true, Relaxed);
        let transfer = matches!(intent, Intent::Transfer(_));
        let prepared = self
            .admit_player(
                &profile,
                ip,
                &mut host,
                deadline,
                Entry::Java {
                    transfer,
                    client: &mut client,
                },
            )
            .await;
        let (registration, (mut target, success)) = match prepared {
            Ok(active) => active,
            Err(error) => {
                let reason = self.login_refusal(&error).await;
                client.send(edge::login_disconnect(&reason)?).await?;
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
                client.acknowledge(usize::try_from(threshold).ok(), None).await
            } => result?,
        };
        Ok(Some(Session::start(
            self,
            client,
            profile,
            Arrival { ip, host, packs },
            registration,
            target,
        )))
    }

    async fn admit_player<'a>(
        &'a self,
        profile: &Profile,
        ip: IpAddr,
        host: &mut String,
        deadline: &watch::Sender<Instant>,
        entry: Entry<'_>,
    ) -> Result<(control::Registration, (placement::Target<'a>, Vec<u8>)), ProxyError> {
        self.check_authority().await?;
        let mut registration = self
            .switches
            .admit(profile, self.patience(), deadline)
            .await?;
        let (transfer, cookie) = match entry {
            Entry::Java { transfer, client } => {
                // No cookie is requested or trusted before online proof.
                let cookie = if transfer
                    && self.sanctions.is_some()
                    && self.config.online_mode
                    && self.seats.network.is_some()
                {
                    client.send(atoll_wire::migration::request()?).await?;
                    atoll_wire::migration::decode_response(&client.receive().await?)?
                } else {
                    None
                };
                (transfer, cookie)
            }
            Entry::Bedrock(passport) => {
                registration.bedrock = Some(passport);
                (false, None)
            }
        };
        if let Some(edge) = &self.sanctions {
            let edition = if registration.bedrock.is_some() {
                atoll_types::players::Edition::Bedrock
            } else {
                atoll_types::players::Edition::Java
            };
            let (identity, original) = edge
                .login(profile, ip, transfer, cookie, &self.seats, edition)
                .await?;
            registration.identity = Some(identity);
            if let Some(original) = original {
                // The player only changed proxies, which is no new visit.
                *host = original;
            } else {
                let member = registration.member()?;
                sanctions::support::remind(edge, self.switches(), member.player, member.epoch);
            }
        }
        let member = registration.member()?;
        self.seats.settled(member.player).await?;
        self.hosted.settled(member.player).await?;
        if registration.bedrock.is_some()
            && let Some(target) = self
                .bedrock_return(profile, ip, &registration, host)
                .await?
        {
            return Ok((registration, target));
        }
        let grant = self
            .seats
            .request(
                || sanctions::Operation::Grant(member),
                move |authority| authority.grant(member.player),
            )
            .await
            .map_err(|_| ProxyError::Backend)?;
        // A grant can come from a different edge. All returning players
        // still need ordinary routing, destination and sanction checks.
        let purpose = if registration.reconnect || grant.is_some() {
            Purpose::Reconnect
        } else {
            Purpose::Join
        };
        let route = self.route_request(profile.id, host, purpose);
        let target = self
            .initial(profile, ip, &registration, route, grant)
            .await?;
        Ok((registration, target))
    }

    async fn login_refusal(&self, error: &ProxyError) -> String {
        match error {
            ProxyError::Denied => "Access denied".into(),
            ProxyError::Refused(reason) => reason.clone(),
            ProxyError::Restricted(reason) => {
                let text = reason.disconnect_text(self.web_appeals.as_ref());
                text.await.into_owned()
            }
            ProxyError::Unverified => sanctions::UNVERIFIED.into(),
            _ => "Backend unavailable".into(),
        }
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

enum Entry<'a> {
    Java {
        transfer: bool,
        client: &'a mut Link,
    },
    Bedrock(Arc<bedrock::Passport>),
}

/// Run `work` until a deadline that it may move itself.
async fn within<T>(
    deadline: &watch::Sender<Instant>,
    work: impl Future<Output = T>,
) -> Result<T, ProxyError> {
    tokio::pin!(work);
    loop {
        let at = *deadline.borrow();
        match timeout_at(at, &mut work).await {
            Ok(output) => return Ok(output),
            Err(_) if *deadline.borrow() > at => {}
            Err(_) => return Err(ProxyError::Timeout),
        }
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
