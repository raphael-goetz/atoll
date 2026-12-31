//! Control the timing of both backend sockets, including the gap between
//! Start Configuration and the last play packet sent by the client.

use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use atoll_control::admission::Authority;
use atoll_proxy::{
    Admission, AdmissionPolicy, Backend, DirectoryPublisher, LocalCommands, MojangVerifier,
    Profile, Proxy, ProxyConfig, ResolvedPlayers, Snapshot, SwitchError, SwitchHandle,
};
use atoll_routing::{
    CompiledPolicy, Conditions, Purpose, Rule, RuleSet, Selection, seats::RequestId,
};
use atoll_types::{
    GroupId, InstanceId,
    players::{PlayerRef, SessionEpoch},
    social::{MoveOutcome, MoveRequest, MoveTarget},
};
use atoll_wire::{
    ConfigPacket, LoginPacket, PROTOCOL_VERSION, PlayPacket, decode_config, decode_login,
    decode_play, edge, limbo, read_frame, serverbound as actions, switch, write_frame,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{AbortHandle, JoinHandle},
    time::timeout,
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
type Move = JoinHandle<std::result::Result<(), SwitchError>>;
const NAME: &str = "Traveler";
const DEADLINE: Duration = Duration::from_secs(8);

/// Answers `/build` in this process and leaves every other command alone.
struct Builds;

impl LocalCommands for Builds {
    fn run<'a>(
        &'a self,
        player: uuid::Uuid,
        command: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            if command == "build wait" {
                return std::future::pending().await;
            }
            let rest = command.strip_prefix("build ")?;
            Some(format!("{player} {rest}"))
        })
    }
}

/// Refuses one server to everybody and lets `open` decide about the others.
struct Doors {
    open: watch::Sender<bool>,
    refused: &'static str,
}

impl AdmissionPolicy for Doors {
    fn subscribe<'a>(&'a self, _: uuid::Uuid, backend: &'a Backend) -> Admission<'a> {
        Box::pin(async move {
            if backend.replica == self.refused {
                watch::channel(false).1
            } else {
                self.open.subscribe()
            }
        })
    }
}

struct Peer {
    socket: TcpStream,
    compression: Option<usize>,
}

#[tokio::test]
async fn policy_publication_changes_a_live_sessions_next_switch() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let target = Backend::ready("target", 1, network.target.local_addr()?, 1);
        let policy = |revision, selection| {
            CompiledPolicy::compile(
                revision,
                &RuleSet {
                    rules: vec![Rule {
                        name: "transfer".into(),
                        when: Conditions {
                            host: Some("localhost".into()),
                            purpose: Some(Purpose::StaffMove),
                            ..Default::default()
                        },
                        selection,
                        ..Default::default()
                    }],
                },
            )
        };
        network.directory.replace(
            Snapshot::new(2, vec![target.clone()])?
                .with_policy(Arc::new(policy(7, Selection::Deny)?)),
        )?;
        assert_eq!(
            network
                .switches
                .switch(Profile::offline(NAME).id, "target")
                .await,
            Err(SwitchError::Unavailable)
        );
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(network.old.receive().await?, actions::chat_ack(1)?);

        network.directory.replace(
            Snapshot::new(3, vec![target])?.with_policy(Arc::new(policy(8, Selection::Lobby)?)),
        )?;
        let (mut destination, requested) = network.prepare().await?;
        destination.send(edge::known_packs()?).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network.acknowledge(&mut destination).await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(destination.receive().await?, actions::known_packs()?);
        destination.finish(&mut network.client).await?;
        requested.await??;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn runtime_moves_distinguish_missing_groups_from_full_instances() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let instance = InstanceId::generate();
        let group = GroupId::generate();
        let target = Backend {
            group: Some(group),
            instance: Some(instance),
            pending: 1,
            ..Backend::ready("named-game", 1, network.target.local_addr()?, 1)
        };
        network.directory.replace(Snapshot::new(2, vec![target])?)?;
        let players = ResolvedPlayers {
            player: Profile::offline(NAME).id,
            leader: None,
        };
        let resolve = Arc::new(move |_: MoveRequest| Some(players));
        for (target, outcome) in [
            (MoveTarget::Instance(instance), MoveOutcome::Full),
            (MoveTarget::Group(group), MoveOutcome::Full),
            (
                MoveTarget::Group(GroupId::generate()),
                MoveOutcome::Unavailable,
            ),
        ] {
            let request = MoveRequest {
                player: PlayerRef::generate(),
                epoch: SessionEpoch::generate(),
                target,
            };
            assert_eq!(
                network
                    .switches
                    .request_move(request, resolve.clone())
                    .await,
                outcome
            );
        }
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(network.old.receive().await?, actions::chat_ack(1)?);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn replaying_a_completed_move_after_returning_never_dials_the_target_again() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let instance = InstanceId::generate();
        network.directory.replace(Snapshot::new(
            2,
            vec![
                Backend::ready("source", 1, network.source.local_addr()?, 1),
                Backend {
                    group: Some(GroupId::generate()),
                    instance: Some(instance),
                    lobby: false,
                    ..Backend::ready("target", 1, network.target.local_addr()?, 1)
                },
            ],
        )?)?;
        let id = RequestId::generate();
        let request = MoveRequest {
            player: PlayerRef::generate(),
            epoch: SessionEpoch::generate(),
            target: MoveTarget::Instance(instance),
        };
        let player = Profile::offline(NAME).id;
        let resolve = Arc::new(move |_: MoveRequest| {
            Some(ResolvedPlayers {
                player,
                leader: None,
            })
        });
        let first = resolve.clone();
        let switches = network.switches.clone();
        let requested =
            tokio::spawn(async move { switches.request_move_with_id(id, request, first).await });
        let mut destination = Peer::backend(&network.target, 0).await?;
        network.transfer(&mut destination).await?;
        assert_eq!(requested.await?, MoveOutcome::Arrived);

        // After moving back, the first destination is eligible again. Only
        // the request receipt can prevent another effective move.
        let switches = network.switches.clone();
        let returning = tokio::spawn(async move { switches.switch(player, "source").await });
        let mut source = Peer::backend(&network.source, 0).await?;
        network.transfer(&mut source).await?;
        returning.await??;
        let inventory = network.switches.occupied();
        assert_eq!(inventory.len(), 1);
        assert_eq!(inventory[0].target.replica, "source");
        for _ in 0..100 {
            tokio::select! {
                biased;
                incoming = network.target.accept() => {
                    incoming?;
                    return Err("a replay dialed the destination again".into());
                }
                outcome = network.switches.request_move_with_id(id, request, resolve.clone()) => {
                    assert_eq!(outcome, MoveOutcome::Unavailable);
                }
            }
            assert!(network.switches.occupied() == inventory);
        }
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(source.receive().await?, actions::chat_ack(1)?);
        Ok(())
    })
    .await?
}

impl Peer {
    fn new(socket: TcpStream) -> Result<Self> {
        socket.set_nodelay(true)?;
        Ok(Self {
            socket,
            compression: None,
        })
    }

    async fn receive(&mut self) -> Result<Vec<u8>> {
        Ok(read_frame(&mut self.socket, self.compression).await?)
    }

    async fn send(&mut self, packet: Vec<u8>) -> Result {
        Ok(write_frame(&mut self.socket, packet, self.compression).await?)
    }

    async fn backend(listener: &TcpListener, threshold: i32) -> Result<Self> {
        let mut peer = Self::new(listener.accept().await?.0)?;
        let profile = Profile::offline(NAME);
        assert_eq!(
            edge::handshake(&peer.receive().await?)?,
            edge::Intent::Login(PROTOCOL_VERSION)
        );
        assert_eq!(
            peer.receive().await?,
            actions::login_start(NAME, profile.id)?
        );
        peer.send(edge::forwarding_request(17)?).await?;
        let response = peer.receive().await?;
        assert!(response.starts_with(&edge::plugin_response(17, Some(vec![]))?));
        assert!(response.len() > 32);
        peer.send(edge::set_compression(threshold)?).await?;
        peer.send(limbo::login_success(profile.id, NAME, true, &[])?)
            .await?;
        assert_eq!(peer.receive().await?, actions::login_acknowledged()?);
        peer.compression = Some(threshold.try_into()?);
        Ok(peer)
    }

    async fn finish(&mut self, client: &mut Peer) -> Result {
        self.finish_with_early(client, &[]).await
    }

    async fn finish_with_early(&mut self, client: &mut Peer, early: &[Vec<u8>]) -> Result {
        self.send(edge::finish_configuration()?).await?;
        assert_eq!(client.receive().await?, edge::finish_configuration()?);
        client.send(actions::finish_configuration()?).await?;
        assert_eq!(self.receive().await?, actions::finish_configuration()?);
        for packet in early {
            self.send(packet.clone()).await?;
        }
        let login = limbo::join(false)?.remove(0);
        self.send(login.clone()).await?;
        assert_eq!(client.receive().await?, login);
        for packet in early {
            assert_eq!(client.receive().await?, *packet);
        }
        Ok(())
    }
}

struct Network {
    client: Peer,
    old: Peer,
    source: TcpListener,
    target: TcpListener,
    directory: DirectoryPublisher,
    switches: SwitchHandle,
    seats: Authority,
    listener: AbortHandle,
}

impl Drop for Network {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

impl Network {
    async fn start() -> Result<Self> {
        Self::playing(None).await
    }

    async fn playing(doors: Option<Arc<Doors>>) -> Result<Self> {
        let mut network = Self::entering(ProxyConfig::default().login_timeout_ms, doors).await?;
        let Self { client, old, .. } = &mut network;
        client.send(actions::known_packs()?).await?;
        assert_eq!(old.receive().await?, actions::client_information()?);
        assert_eq!(old.receive().await?, actions::known_packs()?);
        old.finish(client).await?;
        Ok(network)
    }

    /// Stop before the client answers the first configuration request.
    async fn entering(login_timeout_ms: u64, doors: Option<Arc<Doors>>) -> Result<Self> {
        let listen = (Ipv4Addr::LOCALHOST, 0);
        let edge_listener = TcpListener::bind(listen).await?;
        let address = edge_listener.local_addr()?;
        let source = TcpListener::bind(listen).await?;
        let target = TcpListener::bind(listen).await?;
        let (directory, live) = DirectoryPublisher::new(Snapshot::new(
            1,
            vec![
                Backend::ready("source", 1, source.local_addr()?, 1),
                Backend {
                    lobby: false,
                    ..Backend::ready("target", 1, target.local_addr()?, 1)
                },
            ],
        )?);
        let seats = Authority::standalone();
        let proxy = Proxy::new(
            ProxyConfig {
                listen: address,
                online_mode: false,
                compression_threshold: -1,
                login_timeout_ms,
                ..Default::default()
            },
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(live),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(seats.clone())
        .with_local_commands(Arc::new(Builds));
        let proxy = match doors {
            Some(doors) => proxy.with_policy(doors),
            None => proxy,
        };
        let switches = proxy.switches();
        let listener = tokio::spawn(proxy.serve(edge_listener)).abort_handle();
        let mut client = Peer::new(TcpStream::connect(address).await?)?;
        let profile = Profile::offline(NAME);
        client
            .send(actions::login_handshake(
                "localhost",
                address.port(),
                PROTOCOL_VERSION,
            )?)
            .await?;
        client.send(actions::login_start(NAME, profile.id)?).await?;
        let mut old = Peer::backend(&source, 256).await?;
        old.send(edge::known_packs()?).await?;
        assert_eq!(
            decode_login(&client.receive().await?)?,
            LoginPacket::Success {
                uuid: profile.id,
                compression: false
            }
        );
        client.send(actions::login_acknowledged()?).await?;
        client.send(actions::client_information()?).await?;
        assert_eq!(client.receive().await?, edge::known_packs()?);
        Ok(Self {
            client,
            old,
            source,
            target,
            directory,
            switches,
            seats,
            listener,
        })
    }

    async fn prepare(&self) -> Result<(Peer, Move)> {
        let switches = self.switches.clone();
        let requested =
            tokio::spawn(async move { switches.switch(Profile::offline(NAME).id, "target").await });
        let destination = Peer::backend(&self.target, 0).await?;
        Ok((destination, requested))
    }

    async fn transfer(&mut self, destination: &mut Peer) -> Result {
        destination.send(edge::known_packs()?).await?;
        assert_eq!(self.client.receive().await?, switch::start_configuration()?);
        self.acknowledge(destination).await?;
        self.client.send(actions::known_packs()?).await?;
        assert_eq!(destination.receive().await?, actions::known_packs()?);
        destination.finish(&mut self.client).await
    }

    async fn acknowledge(&mut self, destination: &mut Peer) -> Result {
        self.client
            .send(switch::configuration_acknowledged()?)
            .await?;
        assert_eq!(self.client.receive().await?, switch::reset_chat()?);
        assert_eq!(self.client.receive().await?, edge::known_packs()?);
        assert_eq!(destination.receive().await?, actions::client_information()?);
        Ok(())
    }
}

/// Send a login and return before the proxy answers.
async fn login(address: SocketAddr) -> Result<Peer> {
    let mut client = Peer::new(TcpStream::connect(address).await?)?;
    client
        .send(actions::login_handshake(
            "localhost",
            address.port(),
            PROTOCOL_VERSION,
        )?)
        .await?;
    client
        .send(actions::login_start(NAME, Profile::offline(NAME).id)?)
        .await?;
    Ok(client)
}

#[tokio::test]
async fn a_player_who_reconnects_at_once_waits_for_their_old_session() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let address = network.client.socket.peer_addr()?;

        // The old session is still open when the player is back.
        let mut back = login(address).await?;
        let early = timeout(Duration::from_millis(200), back.receive()).await;
        assert!(early.is_err(), "answered while the old session was open");
        let dialed = timeout(Duration::from_millis(50), network.source.accept()).await;
        assert!(dialed.is_err(), "a second server connection for one player");
        drop(std::mem::replace(&mut network.client, back));
        while network.old.receive().await.is_ok() {}
        let mut server = Peer::backend(&network.source, 256).await?;
        server.send(edge::known_packs()?).await?;
        assert!(matches!(
            decode_login(&network.client.receive().await?)?,
            LoginPacket::Success { .. }
        ));

        // A session that does not end keeps its place. The other login is told.
        let mut other = login(address).await?;
        let LoginPacket::Disconnect(reason) = decode_login(&other.receive().await?)? else {
            return Err("a second session of one player".into());
        };
        assert!(reason.contains("previous connection"), "{reason}");
        network.client.send(actions::login_acknowledged()?).await?;
        assert_eq!(network.client.receive().await?, edge::known_packs()?);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn a_stalled_command_releases_the_relay() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        network
            .client
            .send(actions::command("/build wait")?)
            .await?;
        assert_eq!(
            network.client.receive().await?,
            limbo::status("Command timed out. Its outcome is unknown.")?
        );
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(network.old.receive().await?, actions::chat_ack(1)?);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn a_player_enters_a_hosted_engine_and_local_commands_never_reach_a_backend() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let player = Profile::offline(NAME).id;
        let message = |text: &str| PlayPacket::SystemMessage(text.into());

        network
            .client
            .send(actions::command("/build list")?)
            .await?;
        let reply = decode_play(&network.client.receive().await?)?;
        assert_eq!(reply, message(&format!("{player} list")));
        network.client.send(actions::command("/help")?).await?;
        assert_eq!(network.old.receive().await?, actions::command("/help")?);
        let nobody = uuid::Uuid::nil();
        assert!(!network.switches.tell(nobody, "Nobody".to_owned()));

        let instance = InstanceId::generate();
        network.directory.replace(Snapshot::new(
            2,
            vec![
                Backend::ready("source", 1, network.source.local_addr()?, 1),
                Backend::hosted(
                    GroupId::generate(),
                    instance,
                    1,
                    network.target.local_addr()?,
                    1,
                ),
            ],
        )?)?;
        let switches = network.switches.clone();
        let requested =
            tokio::spawn(async move { switches.switch(player, &instance.to_string()).await });
        let mut destination = Peer::backend(&network.target, 0).await?;
        network.transfer(&mut destination).await?;
        requested.await??;
        assert!(network.switches.occupied().is_empty());

        assert!(network.switches.tell(player, "Build ready".to_owned()));
        let told = decode_play(&network.client.receive().await?)?;
        assert_eq!(told, message("Build ready"));
        network
            .client
            .send(actions::command("/build save")?)
            .await?;
        let reply = decode_play(&network.client.receive().await?)?;
        assert_eq!(reply, message(&format!("{player} save")));
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(destination.receive().await?, actions::chat_ack(1)?);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn login_for_a_drained_virtual_host_enters_limbo_without_dialing() -> Result {
    timeout(DEADLINE, async {
        let listen = (Ipv4Addr::LOCALHOST, 0);
        let listener = TcpListener::bind(listen).await?;
        let address = listener.local_addr()?;
        let backend = TcpListener::bind(listen).await?;
        let endpoint = backend.local_addr()?;
        let mut entries: Vec<_> = ["lobby-a", "lobby-b"]
            .into_iter()
            .map(|name| Backend {
                routing_group: "events".into(),
                draining: true,
                ..Backend::ready(name, 1, endpoint, 20)
            })
            .collect();
        entries.push(Backend::ready("unrelated", 1, endpoint, 20));
        let policy = CompiledPolicy::compile(
            9,
            &RuleSet {
                rules: vec![
                    Rule {
                        name: "event-host".into(),
                        when: Conditions {
                            host: Some("events.example.invalid".into()),
                            ..Default::default()
                        },
                        group: Some("events".into()),
                        ..Default::default()
                    },
                    Rule {
                        name: "other".into(),
                        ..Default::default()
                    },
                ],
            },
        )?;
        let (_publisher, live) =
            DirectoryPublisher::new(Snapshot::new(1, entries)?.with_policy(Arc::new(policy)));
        let proxy = Proxy::new(
            ProxyConfig {
                listen: address,
                online_mode: false,
                compression_threshold: -1,
                ..Default::default()
            },
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(live),
            Arc::new(MojangVerifier::new()?),
        )
        .await?;
        assert_eq!(proxy.routing_revision(), 9);
        let metrics = proxy.metrics();
        let join = async {
            let mut client = Peer::new(TcpStream::connect(address).await?)?;
            let profile = Profile::offline(NAME);
            client
                .send(actions::login_handshake(
                    "events.example.invalid",
                    address.port(),
                    PROTOCOL_VERSION,
                )?)
                .await?;
            client.send(actions::login_start(NAME, profile.id)?).await?;
            assert_eq!(
                decode_login(&client.receive().await?)?,
                LoginPacket::Success {
                    uuid: profile.id,
                    compression: false,
                }
            );
            client.send(actions::login_acknowledged()?).await?;
            for packet in limbo::configuration()? {
                assert!(client.receive().await? == *packet);
            }
            client.send(actions::finish_configuration()?).await?;
            for packet in limbo::join(false)? {
                assert_eq!(client.receive().await?, packet);
            }
            assert!(matches!(
                decode_play(&client.receive().await?)?,
                PlayPacket::SystemMessage(_)
            ));
            let report = metrics.render_prometheus();
            assert!(report.contains("atoll_routing_rejected_draining_total 2\n"));
            assert!(report.contains("atoll_routing_no_destination_total 1\n"));
            assert!(report.contains("atoll_proxy_limbo_players 1\n"));
            Ok::<(), Box<dyn Error>>(())
        };
        tokio::select! {
            biased;
            _ = backend.accept() => Err("drained host was admitted to a backend".into()),
            result = proxy.serve(listener) => {
                result?;
                Err("proxy stopped before limbo".into())
            }
            result = join => result,
        }
    })
    .await?
}

#[tokio::test]
async fn a_player_the_new_lobby_refuses_leaves_a_drained_one_for_another_old_one() -> Result {
    timeout(DEADLINE, async {
        let doors = Doors {
            open: watch::Sender::new(true),
            refused: "new",
        };
        let mut network = Network::playing(Some(Arc::new(doors))).await?;
        let new = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let lobby = |name: &str, endpoint| Backend {
            routing_group: "hub".into(),
            connections: Some(0),
            ..Backend::ready(name, 1, endpoint, 5)
        };
        network.directory.replace(Snapshot::new(
            2,
            vec![
                Backend {
                    draining: true,
                    ..lobby("source", network.source.local_addr()?)
                },
                lobby("target", network.target.local_addr()?),
                Backend {
                    release: Some("new".into()),
                    ..lobby("new", new.local_addr()?)
                },
            ],
        )?)?;
        let mut destination = Peer::backend(&network.target, 0).await?;
        network.transfer(&mut destination).await?;
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(destination.receive().await?, actions::chat_ack(1)?);
        Ok(())
    })
    .await?
}

/// Collects the log of this test's thread, which also runs the proxy.
#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn collect(&self) -> tracing::subscriber::DefaultGuard {
        let log = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .with_writer(move || log.clone())
                .finish(),
        )
    }

    fn text(&self) -> String {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The proxy's only line, which names the cause and nobody.
    fn ended(&self, cause: &str) {
        let text = self.text();
        let lines: Vec<_> = text
            .lines()
            .filter(|line| line.contains("Proxy ends a player's connection"))
            .collect();
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].contains(cause), "{text}");
        assert!(!text.contains(NAME), "{text}");
    }
}

const INTERRUPTED: &str = "The connection to the server was interrupted";

#[tokio::test]
async fn a_player_whose_session_the_proxy_ends_reads_a_reason_and_the_log_has_the_cause() -> Result
{
    let log = Log::default();
    let _guard = log.collect();
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        // Nobody asked the client to leave the world.
        network
            .client
            .send(switch::configuration_acknowledged()?)
            .await?;
        match decode_play(&network.client.receive().await?)? {
            PlayPacket::Disconnect(reason) => assert!(reason.contains(INTERRUPTED), "{reason}"),
            other => return Err(format!("{other:?} instead of a reason").into()),
        }
        assert_eq!(network.client.socket.peek(&mut [0]).await?, 0);
        log.ended("unexpected configuration acknowledgement");
        log.ended("step=Playing server=\"source\"");
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn a_revoked_admission_and_a_servers_own_kick_have_their_own_lines() -> Result {
    timeout(DEADLINE, async {
        let log = Log::default();
        let guard = log.collect();
        let doors = Arc::new(Doors {
            open: watch::Sender::new(true),
            refused: "",
        });
        let network = Network::playing(Some(doors.clone())).await?;
        doors.open.send_replace(false);
        assert_eq!(network.client.socket.peek(&mut [0]).await?, 0);
        log.ended("admission denied");
        drop(guard);

        let log = Log::default();
        let _guard = log.collect();
        let mut network = Network::start().await?;
        let kick = limbo::disconnect("Goodbye")?;
        network.old.send(kick.clone()).await?;
        assert_eq!(network.client.receive().await?, kick);
        assert_eq!(network.client.socket.peek(&mut [0]).await?, 0);
        assert!(!log.text().contains("Proxy ends"), "{}", log.text());
        // Free text stays out of the log, the step and the server do not.
        let text = log.text();
        assert!(text.contains("A player was kicked"), "{text}");
        assert!(text.contains("step=Playing server=\"source\""), "{text}");
        assert!(!text.contains("Goodbye") && !text.contains(NAME), "{text}");
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn an_arrival_that_no_server_takes_has_its_own_line() -> Result {
    let log = Log::default();
    let _guard = log.collect();
    timeout(DEADLINE, async {
        let mut network = Network::entering(8_000, None).await?;
        let Network {
            client, old, seats, ..
        } = &mut network;
        client.send(actions::known_packs()?).await?;
        old.receive().await?;
        old.receive().await?;
        // The world appears, and then nobody writes down the seat.
        seats.suspend()?;
        old.finish(client).await?;
        assert_eq!(client.receive().await?, switch::start_configuration()?);
        let text = log.text();
        let line = text
            .lines()
            .find(|line| line.contains("A server did not take an arriving player"))
            .ok_or("no line")?;
        assert!(
            line.contains("step=ConfirmingSeat server=\"source\""),
            "{line}"
        );
        assert!(line.contains("step_ms="), "{line}");
        assert!(!text.contains(NAME), "{text}");
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn a_join_that_takes_too_long_ends_with_a_reason() -> Result {
    let log = Log::default();
    let _guard = log.collect();
    timeout(DEADLINE, async {
        // The client never answers the first configuration request.
        let mut network = Network::entering(1_500, None).await?;
        loop {
            match decode_config(&network.client.receive().await?)? {
                // The proxy asks whether the client still follows. It does not.
                ConfigPacket::Ping(_) => {}
                ConfigPacket::Disconnect(reason) => {
                    assert!(reason.contains(INTERRUPTED), "{reason}");
                    break;
                }
                other => return Err(format!("{other:?} instead of a reason").into()),
            }
        }
        assert_eq!(network.client.socket.peek(&mut [0]).await?, 0);
        log.ended("connection timed out");
        log.ended("step=Configuring");
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn broken_first_lobby_opener_falls_back_to_limbo() -> Result {
    timeout(DEADLINE, async {
        let local = (Ipv4Addr::LOCALHOST, 0);
        let listener = TcpListener::bind(local).await?;
        let address = listener.local_addr()?;
        let source = TcpListener::bind(local).await?;
        let backend = Backend::ready("source", 1, source.local_addr()?, 1);
        let proxy = Proxy::new(
            ProxyConfig {
                listen: address,
                online_mode: false,
                compression_threshold: -1,
                ..Default::default()
            },
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(atoll_proxy::StaticDirectory::new(vec![backend])?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?;
        let join = async {
            let mut client = login(address).await?;
            let mut old = Peer::backend(&source, 256).await?;
            let mut first = edge::known_packs()?;
            first.pop();
            old.send(first).await?;
            assert!(matches!(
                decode_login(&client.receive().await?)?,
                LoginPacket::Success { .. }
            ));
            client.send(actions::login_acknowledged()?).await?;
            for packet in limbo::configuration()? {
                assert!(
                    client.receive().await? == *packet,
                    "expected limbo configuration"
                );
            }
            client.send(actions::finish_configuration()?).await?;
            assert!(matches!(
                decode_play(&client.receive().await?)?,
                PlayPacket::Login { .. }
            ));
            Ok::<(), Box<dyn Error>>(())
        };
        tokio::select! {
            result = proxy.serve(listener) => { result?; Err("proxy stopped".into()) },
            result = join => result,
        }
    })
    .await?
}

#[tokio::test]
async fn malformed_configuration_opener_leaves_the_original_play_stream_intact() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let (mut destination, requested) = network.prepare().await?;
        let mut truncated = edge::known_packs()?;
        truncated.pop();
        destination.send(truncated).await?;
        assert_eq!(requested.await?, Err(SwitchError::Unavailable));
        network.client.send(actions::chat_ack(2)?).await?;
        assert_eq!(network.old.receive().await?, actions::chat_ack(2)?);
        network.old.send(limbo::status("still connected")?).await?;
        assert_eq!(
            network.client.receive().await?,
            limbo::status("still connected")?
        );
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn ordered_cutover_replays_once_and_discards_the_superseded_stream() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let (mut destination, requested) = network.prepare().await?;

        // Login succeeded, but the destination has yet to send valid configuration.
        // Both directions of play on the original connection must still work.
        let channels = ["test:menu", "test:profile"];
        for packet in [
            switch::registration(&channels, true, true)?,
            actions::chat("in flight")?,
            actions::chat_ack(3)?,
        ] {
            network.client.send(packet.clone()).await?;
            assert_eq!(network.old.receive().await?, packet);
        }
        network.old.send(limbo::status("original")?).await?;
        assert_eq!(network.client.receive().await?, limbo::status("original")?);

        destination.send(edge::known_packs()?).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network.client.send(actions::chat_ack(1)?).await?;
        assert_eq!(network.old.receive().await?, actions::chat_ack(1)?);
        // Deliver both stale packets in a single write while the old socket
        // is still open. Neither packet may reach the client after cutover.
        let mut stale = Vec::new();
        for packet in [limbo::status("stale")?, limbo::disconnect("stale kick")?] {
            write_frame(&mut stale, packet, network.old.compression).await?;
        }
        network.old.socket.write_all(&stale).await?;
        assert!(
            timeout(
                Duration::from_millis(50),
                network.client.socket.peek(&mut [0])
            )
            .await
            .is_err()
        );
        assert!(!requested.is_finished());
        network.acknowledge(&mut destination).await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(destination.receive().await?, actions::known_packs()?);
        // Exact adjacent frames catch duplicate requests or replies on either link.
        let early = [
            limbo::status("first broadcast")?,
            limbo::status("second broadcast")?,
        ];
        destination
            .finish_with_early(&mut network.client, &early)
            .await?;
        requested.await??;
        // Pumpkin only installs registrations on the play listener.
        assert_eq!(
            destination.receive().await?,
            switch::registration(&channels, true, true)?
        );
        network.client.send(actions::player_loaded()?).await?;
        assert_eq!(destination.receive().await?, actions::player_loaded()?);
        let kick = limbo::disconnect("Access revoked")?;
        destination.send(kick.clone()).await?;
        assert_eq!(network.client.receive().await?, kick);
        assert_eq!(network.client.socket.peek(&mut [0]).await?, 0);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn broken_registry_stream_is_discarded_before_fresh_limbo_configuration() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let (mut destination, requested) = network.prepare().await?;
        destination.send(edge::known_packs()?).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network.acknowledge(&mut destination).await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(destination.receive().await?, actions::known_packs()?);

        // Remove the old lobby. The target dies before it can finish its registries.
        let bootstrap = limbo::configuration()?;
        assert_eq!(decode_config(&bootstrap[1])?, ConfigPacket::RegistryData);
        destination.send(bootstrap[1].clone()).await?;
        network.directory.replace(Snapshot::new(
            2,
            vec![Backend {
                lobby: false,
                ..Backend::ready("target", 1, network.target.local_addr()?, 1)
            }],
        )?)?;
        drop(destination);
        let ConfigPacket::Ping(id) = decode_config(&network.client.receive().await?)? else {
            return Err("expected a configuration barrier before recovery".into());
        };
        network.client.send(actions::config_pong(id)?).await?;
        let mut first = network.client.receive().await?;
        if first == switch::reset_chat()? {
            first = network.client.receive().await?;
        }
        assert_eq!(first, bootstrap[0]);
        for expected in &bootstrap[1..] {
            assert!(
                network.client.receive().await? == *expected,
                "unexpected limbo configuration packet"
            );
        }
        network
            .client
            .send(actions::finish_configuration()?)
            .await?;
        assert!(matches!(
            decode_play(&network.client.receive().await?)?,
            PlayPacket::Login { .. }
        ));
        assert!(requested.await?.is_err());
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn early_known_packs_reply_waits_for_the_matching_destination_request() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let (mut destination, requested) = network.prepare().await?;
        let opener = limbo::configuration()?[0].clone();
        destination.send(opener.clone()).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network
            .client
            .send(switch::configuration_acknowledged()?)
            .await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(network.client.receive().await?, switch::reset_chat()?);
        assert_eq!(network.client.receive().await?, opener);
        assert_eq!(destination.receive().await?, actions::client_information()?);
        assert!(
            timeout(Duration::from_millis(50), destination.socket.peek(&mut [0]))
                .await
                .is_err()
        );
        destination.send(edge::known_packs()?).await?;
        assert_eq!(network.client.receive().await?, edge::known_packs()?);
        assert_eq!(destination.receive().await?, actions::known_packs()?);
        destination.finish(&mut network.client).await?;
        requested.await??;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn shutdown_tries_the_next_lobby_without_losing_the_client() -> Result {
    shutdown_move(false).await
}

#[tokio::test]
async fn chat_during_shutdown_gets_a_retry_notice() -> Result {
    shutdown_move(true).await
}

async fn shutdown_move(in_flight: bool) -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        network.directory.replace(Snapshot::new(
            2,
            vec![Backend::ready("target", 1, network.target.local_addr()?, 1)],
        )?)?;
        network.old.send(switch::shutdown()?).await?;
        let mut lobby = Peer::backend(&network.target, 256).await?;
        lobby.send(edge::known_packs()?).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        if in_flight {
            network.client.send(actions::chat("in flight")?).await?;
        }
        network.client.send(actions::chat_ack(1)?).await?;
        network.acknowledge(&mut lobby).await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(lobby.receive().await?, actions::known_packs()?);
        lobby.finish(&mut network.client).await?;
        if in_flight {
            assert_eq!(
                network.client.receive().await?,
                limbo::status("Message not delivered. Send it again.")?
            );
        }
        let packet = actions::chat("after shutdown")?;
        network.client.send(packet.clone()).await?;
        assert_eq!(lobby.receive().await?, packet);
        lobby.send(limbo::status("ready")?).await?;
        assert_eq!(network.client.receive().await?, limbo::status("ready")?);
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn three_failed_lobbies_yield_to_limbo_before_retrying_placement() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let mut lobbies = Vec::new();
        let mut entries = Vec::new();
        for name in ["lobby-a", "lobby-b", "lobby-c", "lobby-d"] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            entries.push(Backend::ready(name, 1, listener.local_addr()?, 1));
            lobbies.push(listener);
        }
        network.directory.replace(Snapshot::new(2, entries)?)?;
        network.old.send(switch::shutdown()?).await?;
        for lobby in &lobbies[..3] {
            // Each failed generation must be skipped on the next attempt.
            drop(Peer::backend(lobby, 256).await?);
        }
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network
            .client
            .send(switch::configuration_acknowledged()?)
            .await?;
        assert_eq!(network.client.receive().await?, switch::reset_chat()?);
        for packet in limbo::configuration()? {
            assert!(network.client.receive().await? == *packet);
        }
        network
            .client
            .send(actions::finish_configuration()?)
            .await?;
        for packet in limbo::join(false)? {
            assert_eq!(network.client.receive().await?, packet);
        }
        assert!(matches!(
            decode_play(&network.client.receive().await?)?,
            PlayPacket::SystemMessage(_)
        ));
        let PlayPacket::KeepAlive(token) = decode_play(&network.client.receive().await?)? else {
            return Err("missing limbo keepalive".into());
        };
        network.client.send(actions::keep_alive(token)?).await?;
        let mut fourth = Peer::backend(&lobbies[3], 256).await?;
        fourth.send(edge::known_packs()?).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network.acknowledge(&mut fourth).await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(fourth.receive().await?, actions::known_packs()?);
        fourth.finish(&mut network.client).await
    })
    .await?
}

#[tokio::test]
async fn loss_after_finish_acknowledgement_restarts_from_play() -> Result {
    timeout(DEADLINE, async {
        let mut network = Network::start().await?;
        let (mut destination, requested) = network.prepare().await?;
        destination.send(edge::known_packs()?).await?;
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network.acknowledge(&mut destination).await?;
        network.client.send(actions::known_packs()?).await?;
        assert_eq!(destination.receive().await?, actions::known_packs()?);
        destination.send(edge::finish_configuration()?).await?;
        assert_eq!(
            network.client.receive().await?,
            edge::finish_configuration()?
        );
        network
            .client
            .send(actions::finish_configuration()?)
            .await?;
        assert_eq!(
            destination.receive().await?,
            actions::finish_configuration()?
        );
        network.directory.replace(Snapshot::new(2, vec![])?)?;
        drop(destination);
        assert!(requested.await?.is_err());
        for packet in limbo::join(false)? {
            assert_eq!(network.client.receive().await?, packet);
        }
        assert_eq!(
            network.client.receive().await?,
            switch::start_configuration()?
        );
        network
            .client
            .send(switch::configuration_acknowledged()?)
            .await?;
        assert_eq!(network.client.receive().await?, switch::reset_chat()?);
        for packet in limbo::configuration()? {
            assert!(network.client.receive().await? == *packet);
        }
        network
            .client
            .send(actions::finish_configuration()?)
            .await?;
        assert!(matches!(
            decode_play(&network.client.receive().await?)?,
            PlayPacket::Login { .. }
        ));
        Ok(())
    })
    .await?
}
