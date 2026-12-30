//! Bedrock owns signaling, sign-in and the client view of the world. The
//! session, admission checks and seat lifetime belong to the common proxy.

mod play;
mod rejoin;
pub(super) mod serving;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, OnceLock, atomic::AtomicI32},
    time::Duration,
};

use atoll_nethernet::{Listener, Status};
use atoll_wire::bedrock::login::{self, LoginError, XboxKeys};
use serde::Deserialize;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::{Instant, sleep, timeout},
};

use crate::{
    Entry, Profile, Proxy, ProxyError, SwitchHandle,
    session::{Arrival, Session},
    transport::Peer,
    within,
};

pub(super) use play::{Client, Game};

/// The optional Bedrock endpoint shares the Java listener's authentication policy.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BedrockConfig {
    /// A single address and port for TCP and UDP.
    #[serde(deserialize_with = "crate::config::address")]
    pub listen: SocketAddr,
    /// Persistent server identity. Include this private file in protected backups.
    pub identity_key: PathBuf,
    /// Public IP address to advertise through a port forward.
    pub external_ip: Option<IpAddr>,
    /// One of the account marks accepted by [login::valid_prefix].
    pub username_prefix: String,
}

impl Default for BedrockConfig {
    fn default() -> Self {
        Self {
            listen: (Ipv4Addr::LOCALHOST, 19132).into(),
            identity_key: "data/bedrock.key".into(),
            external_ip: None,
            username_prefix: ".".into(),
        }
    }
}

/// A bound pair of sockets belonging to one proxy.
pub struct BedrockListener {
    transport: Listener,
    owner: SwitchHandle,
    keys: watch::Sender<Option<XboxKeys>>,
    prefix: watch::Sender<String>,
    returns: Arc<rejoin::Returns>,
}

impl BedrockListener {
    /// The actual TCP and UDP endpoint, including an assigned ephemeral port.
    pub fn local_addr(&self) -> SocketAddr {
        self.transport.local_addr()
    }

    pub(super) fn belongs_to(&self, proxy: &Proxy) -> bool {
        self.owner.same_as(&proxy.switches)
    }

    pub(super) fn drain(&self) {
        self.transport.drain();
    }

    pub(super) async fn accept(&self) -> Option<(Arc<atoll_nethernet::Session>, SocketAddr)> {
        self.transport.accept().await
    }

    pub(super) async fn maintain(&self) {
        tokio::join!(self.refresh_keys(), self.returns.expire());
    }

    async fn refresh_keys(&self) {
        if self.keys.borrow().is_none() {
            return;
        }
        loop {
            sleep(Duration::from_secs(3600)).await;
            match XboxKeys::fetch().await {
                Ok(keys) => {
                    self.keys.send_replace(Some(keys));
                }
                Err(_) => tracing::warn!("Could not refresh Xbox sign-in keys"),
            }
        }
    }

    pub(super) fn login(&self) -> Login {
        Login {
            keys: self.keys.borrow().clone(),
            prefix: self.prefix.borrow().clone(),
            returns: self.returns.clone(),
        }
    }
}

// Limiting just the CPU workers lets bursts wait inside the login deadline.
// Workers keep their permit even if the caller times out or the listener changes.
static SIGN_INS: Semaphore = Semaphore::const_new(8);

async fn sign_in_slot(workers: &Semaphore) -> Result<tokio::sync::SemaphorePermit<'_>, ProxyError> {
    workers.acquire().await.map_err(|_| ProxyError::Limit)
}

/// Count active visits, not tasks still flushing a transfer. Bedrock alone
/// cannot take the last Java slot unless there is only one slot to share.
pub(super) struct Capacity {
    all: Arc<Semaphore>,
    native: OnceLock<Arc<Semaphore>>,
    native_limit: usize,
}

pub(super) type Admission = (OwnedSemaphorePermit, OwnedSemaphorePermit);

impl Capacity {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            all: Arc::new(Semaphore::new(limit)),
            native: OnceLock::new(),
            native_limit: limit.saturating_sub(1).max(1),
        }
    }

    pub(super) fn java(&self) -> Option<OwnedSemaphorePermit> {
        self.all.clone().try_acquire_owned().ok()
    }

    pub(super) fn bedrock(&self) -> Option<Admission> {
        let native = self
            .native
            .get_or_init(|| Arc::new(Semaphore::new(self.native_limit)));
        Some((native.clone().try_acquire_owned().ok()?, self.java()?))
    }
}

pub(super) struct Login {
    keys: Option<XboxKeys>,
    prefix: String,
    returns: Arc<rejoin::Returns>,
}

pub(super) struct Passport {
    identity: login::Identity,
    address: SocketAddr,
    entity: i32,
    dimension: AtomicI32,
    tables: OnceLock<atoll_wire::bedrock::link::Tables>,
    resources: OnceLock<crate::packs::bedrock::Decision>,
    returns: Arc<rejoin::Returns>,
    receipt: std::sync::Mutex<Option<rejoin::Receipt>>,
}

impl Proxy {
    /// Reserve the public sockets before starting [Self::serve_with_bedrock].
    pub async fn bind_bedrock(&self, config: BedrockConfig) -> Result<BedrockListener, ProxyError> {
        let mut pool = atoll_nethernet::SocketPool::for_connections(self.config.max_connections);
        pool.observe(reporter(None));
        self.bind_in(config, &mut pool).await
    }

    async fn bind_in(
        &self,
        config: BedrockConfig,
        pool: &mut atoll_nethernet::SocketPool,
    ) -> Result<BedrockListener, ProxyError> {
        self.config.validate(config.listen)?;
        if !login::valid_prefix(&config.username_prefix) {
            return Err(ProxyError::Config("invalid Bedrock name mark"));
        }
        let online = self.config.online_mode;
        let keys = watch::Sender::new(if online {
            Some(XboxKeys::fetch().await.map_err(refusal)?)
        } else {
            None
        });
        let verifier = keys.subscribe();
        let population = self.switches.clone();
        let name = self
            .config
            .motd
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        let content = self.content.clone();
        let max_players = self.config.max_players;
        let transport = Listener::bind_in(
            atoll_nethernet::Config {
                address: config.listen,
                external_ip: config.external_ip,
                identity_key: config.identity_key,
                online,
                verify_token: Arc::new(move |token| {
                    let snapshot = verifier.borrow().clone();
                    match snapshot {
                        Some(keys) => keys.verify_offer(token).ok(),
                        None if !online => login::offline_offer_key(token).ok(),
                        None => None,
                    }
                }),
                status: Arc::new(move || {
                    let players = population.confirmed_count();
                    let published = content
                        .as_ref()
                        .and_then(|c| c.bedrock_name(players, max_players));
                    Status {
                        name: published.as_deref().unwrap_or(&name).to_owned(),
                        level: "Atoll".into(),
                        players,
                        max_players,
                        version: login::VERSION.into(),
                        protocol: login::PROTOCOL as u32,
                    }
                }),
            },
            pool,
        )
        .await?;
        Ok(BedrockListener {
            transport,
            owner: self.switches.clone(),
            keys,
            prefix: watch::Sender::new(config.username_prefix),
            returns: Arc::default(),
        })
    }

    pub(super) async fn bedrock_connection(
        &self,
        socket: Arc<atoll_nethernet::Session>,
        address: SocketAddr,
        login: Login,
        admission: Admission,
    ) -> Result<(), ProxyError> {
        let started = Instant::now();
        let deadline = watch::Sender::new(started + self.deadline());
        let mut negotiated = false;
        let attempt = socket.attempt();
        let reject = |error| {
            attempt.finish(Some(login_failure(error)));
            refusal(error)
        };
        let result = within(&deadline, async {
            let request = socket.recv().await.ok_or(ProxyError::Denied)?;
            let version = login::requested_protocol(&request).map_err(reject)?;
            attempt.protocol(version);
            attempt.mark("version", "The server did not send its network settings.");
            let settings = login::settings_for(version).map_err(reject)?;
            socket.send(settings.into()).await?;
            negotiated = true;
            attempt.mark("settings", "Minecraft did not finish signing in.");
            let batch = socket.recv().await.ok_or(ProxyError::Denied)?;
            let peer = socket.peer_key().map(<[u8]>::to_vec);
            let permit = sign_in_slot(&SIGN_INS).await?;
            let identity = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                login::authenticate(&batch, login.keys.as_ref(), peer.as_deref(), &login.prefix)
            })
            .await
            .map_err(|_| ProxyError::Denied)?
            .map_err(reject)?;
            attempt.mark(
                "sign_in",
                "The network did not admit the player to a world.",
            );
            let profile = Profile {
                id: identity.player.0,
                name: identity.name.clone(),
                properties: Vec::new(),
            };
            let ip = address.ip().to_canonical();
            let mut host = hostname(&identity.server_address).to_owned();
            let passport = Arc::new(Passport {
                identity,
                address,
                entity: (rand::random::<i32>() & i32::MAX) | (1 << 30),
                dimension: AtomicI32::new(-1),
                tables: OnceLock::new(),
                resources: OnceLock::new(),
                returns: login.returns,
                receipt: Default::default(),
            });
            let mut client = Client::new(socket.clone(), passport.clone(), admission);
            let (registration, (target, _)) = self
                .admit_player(&profile, ip, &mut host, &deadline, Entry::Bedrock(passport))
                .await?;
            attempt.mark(
                "admitted",
                "The resource pack offer did not reach Minecraft.",
            );
            self.offer_bedrock(
                &mut client,
                &target,
                &host,
                ip,
                socket.advertised_addr().ip(),
                &deadline,
            )
            .await?;
            Session::start(
                self,
                Peer::Bedrock(Box::new(client)),
                profile,
                Arrival {
                    ip,
                    host,
                    packs: None,
                },
                registration,
                target,
            )
            .await
        })
        .await
        .and_then(std::convert::identity);
        let session = match result {
            Ok(session) => session,
            Err(error) => {
                match &error {
                    ProxyError::Restricted(_) => {
                        attempt.finish(Some("A network restriction blocked this player."))
                    }
                    ProxyError::Unverified => {
                        attempt.finish(Some("Could not check the network’s access rules."))
                    }
                    ProxyError::Limit => {
                        attempt.finish(Some("Too many players tried to sign in at once."))
                    }
                    ProxyError::Refused(_) => {
                        attempt.finish(Some("The network refused admission."))
                    }
                    _ => {}
                }
                let reason = self.login_refusal(&error).await;
                let _ = timeout(
                    Duration::from_secs(1),
                    dismiss(&socket, &reason, negotiated),
                )
                .await;
                return Err(error);
            }
        };
        let at = *deadline.borrow();
        self.run_session(session, started, at).await
    }
}

fn reporter(host: Option<atoll_ops::bedrock::Host>) -> atoll_nethernet::Reporter {
    Arc::new(move |report| {
        let atoll_nethernet::Report {
            stages,
            elapsed_ms,
            protocol,
            failure,
        } = report;
        if let Some(reason) = failure {
            tracing::warn!(target: "atoll_proxy::bedrock::join", steps_ms = ?stages, elapsed_ms, protocol, supported = login::PROTOCOL, reason, "Bedrock join failed");
            if let Some(host) = &host {
                host.failed(reason);
            }
        } else {
            tracing::info!(target: "atoll_proxy::bedrock::join", steps_ms = ?stages, elapsed_ms, protocol, supported = login::PROTOCOL, "Bedrock join confirmed");
        }
    })
}

fn login_failure(error: LoginError) -> &'static str {
    match error {
        LoginError::Older => "Minecraft is older than the versions this server supports.",
        LoginError::Newer => "Minecraft is newer than the versions this server supports.",
        LoginError::Version => "This server cannot use that version of Minecraft.",
        LoginError::Name => "The network cannot use this player name.",
        LoginError::Rejected => "Could not verify the player’s Xbox sign-in.",
        LoginError::Unavailable => "Xbox sign-in is unavailable.",
        LoginError::Malformed => "Could not read the Bedrock sign-in packets.",
    }
}

fn hostname(address: &str) -> &str {
    if address.parse::<IpAddr>().is_ok() {
        return address;
    }
    let host = address
        .rsplit_once(':')
        .filter(|(_, port)| port.parse::<u16>().is_ok())
        .map_or(address, |(host, _)| host);
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

fn refusal(reason: LoginError) -> ProxyError {
    ProxyError::Refused(reason.to_string())
}

async fn dismiss(
    socket: &atoll_nethernet::Session,
    reason: &str,
    negotiated: bool,
) -> Result<(), ProxyError> {
    let packet = login::disconnect(reason, negotiated).map_err(refusal)?;
    socket.send(packet.into()).await?;
    socket.flush_reliable(Duration::from_millis(500)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MojangVerifier, ProxyConfig, StaticDirectory};

    #[test]
    fn virtual_host_preserves_unbracketed_ipv6_and_strips_ports() {
        for (offered, expected) in [
            ("lobby.example:19132", "lobby.example"),
            ("lobby.example", "lobby.example"),
            ("127.0.0.1:19132", "127.0.0.1"),
            ("[::1]:19132", "::1"),
            ("::1", "::1"),
        ] {
            assert_eq!(hostname(offered), expected);
        }
    }

    async fn proxy(online_mode: bool) -> anyhow::Result<Proxy> {
        Ok(Proxy::new(
            ProxyConfig {
                online_mode,
                ..Default::default()
            },
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(Vec::new())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?)
    }

    #[tokio::test]
    async fn bedrock_waits_without_dialing_a_java_only_lobby() -> anyhow::Result<()> {
        let java = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let backend = crate::Backend::ready("java", 1, java.local_addr()?, 5);
        let mut edge = proxy(false).await?;
        edge.directory = Arc::new(StaticDirectory::new(vec![backend])?);
        let profile = Profile {
            id: uuid::Uuid::new_v4(),
            name: ".Visitor".into(),
            properties: Vec::new(),
        };
        let passport = Arc::new(Passport {
            identity: login::Identity {
                player: atoll_types::PlayerId(profile.id),
                name: profile.name.clone(),
                xuid: 0,
                verified: false,
                language: "en_US".into(),
                device: 1,
                client_data: "{}".into(),
                server_address: "lobby.example".into(),
            },
            address: java.local_addr()?,
            entity: 1 << 30,
            dimension: AtomicI32::new(-1),
            tables: OnceLock::new(),
            resources: OnceLock::new(),
            returns: Arc::default(),
            receipt: Default::default(),
        });
        let deadline = watch::Sender::new(Instant::now() + edge.deadline());
        let mut host = String::new();
        let login = edge.admit_player(
            &profile,
            Ipv4Addr::LOCALHOST.into(),
            &mut host,
            &deadline,
            Entry::Bedrock(passport),
        );
        tokio::select! {
            biased;
            _ = java.accept() => anyhow::bail!("reserved a Java-only backend"),
            result = login => {
                let (_registration, (target, success)) = result?;
                assert!(target.server.is_none());
                assert!(success.is_empty());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_burst_waits_for_sign_in_and_leaves_java_room() -> anyhow::Result<()> {
        assert!(Capacity::new(1).bedrock().is_some());
        let slots = Capacity::new(2);
        let first = slots.bedrock().ok_or(ProxyError::Limit)?;
        assert!(slots.bedrock().is_none());
        let _java = slots.java().ok_or(ProxyError::Limit)?;
        assert!(slots.java().is_none());
        drop(first);
        // A Java player already using the reserve must not cost two slots.
        let _replacement = slots.bedrock().ok_or(ProxyError::Limit)?;
        assert!(slots.java().is_none());
        let workers = Semaphore::new(1);
        let first = sign_in_slot(&workers).await?;
        let next = sign_in_slot(&workers);
        tokio::pin!(next);
        tokio::select! {
            biased;
            _ = &mut next => anyhow::bail!("busy workers must queue the next login"),
            () = std::future::ready(()) => {}
        }
        drop(first);
        let _second = tokio::time::timeout(Duration::from_secs(1), next).await??;
        Ok(())
    }

    #[tokio::test]
    async fn occupied_bedrock_port_does_not_stop_java_and_is_retried() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let java = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let busy = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = java.local_addr()?;
        let listen = busy.local_addr()?;
        let mut edge = proxy(false).await?;
        edge.config.bedrock = Some(BedrockConfig {
            listen,
            identity_key: home.path().join("identity"),
            ..Default::default()
        });
        let task = tokio::spawn(edge.serve(java));
        tokio::time::timeout(Duration::from_secs(10), atoll_wire::ping(address)).await??;
        drop(busy);
        tokio::time::timeout(Duration::from_secs(20), async {
            while tokio::net::TcpStream::connect(listen).await.is_err() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        tokio::time::timeout(Duration::from_secs(10), atoll_wire::ping(address)).await??;
        task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn listener_keeps_the_authentication_policy_of_its_owner() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let offline = proxy(false).await?;
        assert!(offline.config.bedrock.is_none());
        let mut settings = BedrockConfig {
            listen: (Ipv4Addr::UNSPECIFIED, 0).into(),
            identity_key: home.path().join("identity"),
            ..Default::default()
        };
        assert!(matches!(
            offline.bind_bedrock(settings.clone()).await,
            Err(ProxyError::Config(_))
        ));
        assert!(!settings.identity_key.exists());
        settings.listen.set_ip(Ipv4Addr::LOCALHOST.into());
        let listener = offline.bind_bedrock(settings).await?;
        assert!(listener.belongs_to(&offline));
        let online = proxy(true).await?;
        let java = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        assert!(matches!(
            online.serve_with_bedrock(java, listener).await,
            Err(ProxyError::Config(_))
        ));
        Ok(())
    }
}
