//! Native Bedrock and Java clients share the same managed worlds, admission
//! records and reservations. Only the node reporting the engines is simulated.

#[path = "bedrock/party.rs"]
mod party;
#[path = "bedrock/rejoin.rs"]
mod rejoin;
#[path = "bedrock/resources.rs"]
pub(crate) mod resources;
#[path = "bedrock/support.rs"]
mod support;

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use atoll_control::{
    self as control, Assignment, Boundary, Change, RuntimePhase, RuntimeReport,
    admission::Authority,
};
use atoll_proxy::{
    Backend, BedrockConfig, DirectoryPublisher, Proxy, Snapshot, StaticDirectory, SwitchError,
    sanctions::{EdgeConfig, local_authority},
};
use atoll_pumpkin::{
    Distro, Engine, EngineConfig, LobbyConfig, ManagedArrival, MatchTemplate, RunningEngine,
};
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotEvent, BotOptions, bedrock};
use atoll_types::{InstanceId, Timestamp};
use serde_json::json;
use tokio::{
    net::TcpListener,
    sync::broadcast,
    time::{sleep, timeout},
};
use uuid::Uuid;

use super::{Edge, Result, Sessions, forwarded_config, matchmaking::Node, offline, secret};

const WAIT: Duration = Duration::from_secs(30);

fn change(store: &Store, scope: Boundary, command: impl Change) -> Result {
    store.write(|tx| {
        command
            .preview(tx, store, scope, Timestamp::now())?
            .commit(tx)?;
        Ok(())
    })?;
    Ok(())
}

fn assignments(store: &Store) -> Result<(Node, Assignment, Assignment)> {
    let node = Node::with_group(
        store.clone(),
        "lobby",
        "lobby",
        json!({"distro":"lobby","capacity":{"players":4}}),
    )?;
    let lobby = node.poll()?.assignments.remove(0).assignment;
    change(
        store,
        Boundary::Installation,
        control::ScaleGroup {
            network_id: node.network,
            group_id: lobby.group_id,
            replicas: 2,
            expires_at: None,
        },
    )?;
    let snapshot = node.poll()?;
    let other = snapshot
        .assignments
        .into_iter()
        .map(|w| w.assignment)
        .find(|a| a.id != lobby.id)
        .ok_or("no second assignment")?;
    for phase in ["preparing", "starting", "ready"] {
        change(
            store,
            Boundary::Node(node.network, snapshot.node.credential_id),
            serde_json::from_value::<control::Report>(json!({
                "network_id":node.network,"node_id":other.node_id,"instance_id":other.id,
                "generation":other.generation,"phase":phase,"reason":"node_acknowledged"
            }))?,
        )?;
    }
    Ok((node, lobby, other))
}

struct Server {
    backend: Backend,
    engine: RunningEngine,
    spawn_x: f64,
    refuse: Arc<AtomicBool>,
    lose_proof: Arc<AtomicBool>,
}

impl Server {
    async fn start(root: &Path, key: &str, a: Assignment, x: i32) -> Result<Self> {
        Self::start_in(root, key, a, x, Distro::Lobby.settings()).await
    }

    async fn start_in(
        root: &Path,
        key: &str,
        a: Assignment,
        x: i32,
        settings: EngineConfig,
    ) -> Result<Self> {
        let config = forwarded_config(root, key, Ipv4Addr::LOCALHOST.into())?;
        let config = EngineConfig {
            data_dir: config.data_dir,
            forwarding: config.forwarding,
            online_mode: false,
            max_players: 4,
            port: 0,
            april_fools: false,
            view_distance: 3,
            simulation_distance: 2,
            lobby: settings.lobby.map(|_| LobbyConfig {
                spawn: [x, 64, 0],
                ..Default::default()
            }),
            ..settings
        };
        let refuse = Arc::new(AtomicBool::new(false));
        let lose_proof = Arc::new(AtomicBool::new(false));
        let (reject, lose) = (refuse.clone(), lose_proof.clone());
        let target = (a.id, a.generation);
        let engine = Engine::start_managed(
            config,
            Arc::new(move |socket, key| {
                let (reject, lose) = (reject.clone(), lose.clone());
                Box::pin(async move {
                    let pending = control::handoff::accept(socket, key, target).await?;
                    if reject.swap(false, Ordering::SeqCst) {
                        return Err(std::io::ErrorKind::PermissionDenied.into());
                    }
                    Ok(ManagedArrival {
                        epoch: pending.claim().member.epoch,
                        slot: None,
                        player: pending.claim().member.player,
                        spectator: pending.spectator(),
                        expires_at: pending.claim().expires_at,
                        confirm: Box::pin(async move {
                            // Lose the socket only after the new world loaded.
                            if lose.swap(false, Ordering::SeqCst) {
                                return Err(std::io::ErrorKind::ConnectionAborted.into());
                            }
                            pending.loaded().await
                        }),
                    })
                })
            }),
        )
        .await?;
        let backend = Backend {
            group: Some(a.group_id),
            instance: Some(a.id),
            includes_local: true,
            participant_limit: Some(4),
            participants: Some(0),
            ..Backend::ready(&a.id.to_string(), a.generation, engine.local_addr(), 4)
        };
        Ok(Self {
            backend,
            engine,
            spawn_x: f64::from(x) + 0.5,
            refuse,
            lose_proof,
        })
    }
}

async fn report(node: &Node, store: &Store, servers: [&Server; 2]) -> Result {
    let snapshot = node.poll()?;
    let mut instances = Vec::new();
    for server in servers {
        let metrics = loop {
            let metrics = server.engine.sample_runtime_metrics().await?;
            if metrics.tick_count >= 2 {
                break metrics;
            }
            sleep(Duration::from_millis(20)).await;
        };
        let runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            connection_limit: 4,
            participant_limit: 4,
            capabilities: ["java".into(), "velocity".into()].into(),
            connections: Some(metrics.players),
            participants: Some(metrics.participants),
            metrics,
            ..Default::default()
        };
        instances.push(json!({
            "instance_id":server.backend.instance,"generation":server.backend.generation,
            "live":true,"ready":true,"cpu_millis":100,"rss_bytes":512,"attempts":1,
            "limits_enforced":false,"log_rotations":0,"log_error":false,"runtime":runtime
        }));
    }
    change(
        store,
        Boundary::Node(node.network, snapshot.node.credential_id),
        serde_json::from_value::<control::Heartbeat>(json!({
            "network_id":node.network,"node_id":snapshot.node.id,"generation":snapshot.generation,
            "architecture":"test","labels":[],"logical_cpus":2,"total_memory_bytes":2048,
            "available_memory_bytes":1024,"cpu_millis":200,"cached_digests":[],"instances":instances
        }))?,
    )
}

async fn listen(proxy: Proxy, root: &Path) -> Result<(Edge, SocketAddr)> {
    let tcp = TcpListener::bind(offline().listen).await?;
    let addr = tcp.local_addr()?;
    let listener = proxy
        .bind_bedrock(BedrockConfig {
            listen: (Ipv4Addr::LOCALHOST, 0).into(),
            identity_key: root.join("identity.key"),
            ..Default::default()
        })
        .await?;
    let address = listener.local_addr();
    let metrics = proxy.metrics();
    let switches = proxy.switches();
    let listener = tokio::spawn(proxy.serve_with_bedrock(tcp, listener)).abort_handle();
    Ok((
        Edge {
            addr,
            listener,
            metrics,
            switches,
        },
        address,
    ))
}

async fn until(mut done: impl FnMut() -> bool) -> Result {
    timeout(WAIT, async {
        while !done() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

async fn seated(edge: &Edge, seats: &Authority, server: &Server) -> Result {
    until(|| {
        let claims = edge.switches.occupied();
        claims.len() == 2
            && claims
                .iter()
                .all(|claim| claim.target.replica == server.backend.replica)
            && seats
                .inspect()
                .is_ok_and(|s| s.occupied == 2 && s.held == 0)
    })
    .await
}

struct Pair {
    java: Bot,
    bed: bedrock::Bot,
    player: Uuid,
    entity: i32,
}

// Two overworlds require a trip through an empty dimension. A spawn from
// either server must follow both replies, even on an unplanned fallback.
async fn next_spawn(events: &mut broadcast::Receiver<bedrock::Event>) -> Result {
    let mut dimensions = Vec::new();
    loop {
        match events.recv().await? {
            bedrock::Event::DimensionAcknowledged(id) => dimensions.push(id),
            bedrock::Event::Spawned => {
                assert_eq!(dimensions, [1, 0]);
                return Ok(());
            }
            bedrock::Event::Disconnected(reason) => return Err(reason.into()),
            _ => {}
        }
    }
}

impl Pair {
    async fn join(edge: &Edge, address: SocketAddr, lobby: &Server, locale: &str) -> Result<Self> {
        let (java, bed) = tokio::join!(
            Bot::connect(
                edge.addr,
                BotOptions {
                    connect_timeout: WAIT,
                    observe_blocks: true,
                    observe_sounds: true,
                    pack_responses: vec![vec![atoll_wire::packs::Status::Loaded]],
                    ..BotOptions::named("Walker")
                }
            ),
            bedrock::Bot::connect(
                address,
                bedrock::BotOptions {
                    locale: locale.into(),
                    ..bedrock::BotOptions::named("Walker")
                }
            ),
        );
        let java = java.context("Java lobby login")?;
        let bed = bed.context("Bedrock lobby login")?;
        // The proxy assigns its own offline UUID. The bot's self-signed
        // identity is deliberately not authoritative.
        let player = lobby
            .engine
            .online_players()
            .into_iter()
            .find(|p| p.name == ".Walker")
            .ok_or("missing marked Bedrock name")?
            .uuid;
        assert_ne!(player, java.uuid());
        let entity = bed.entity_id();
        Ok(Self {
            java,
            bed,
            player,
            entity,
        })
    }

    async fn together(&mut self, server: &Server) -> Result {
        let x = server.spawn_x;
        self.java.wait_for(
            |e| matches!(e, BotEvent::EntitySpawned { uuid, entity_id, position }
                if *uuid == self.player && *entity_id == self.entity && (position[0] - x).abs() < 0.1),
            WAIT,
        ).await.context("Java sees the arriving Bedrock player")?;
        self.bed
            .wait_until(
                |s| {
                    s.dimension == 0
                        && (s.position[0] - x).abs() < 0.1
                        && s.players.contains_key(&self.java.uuid())
                        && s.entities
                            .get(&self.java.entity_id())
                            .is_some_and(|p| p.name == "Walker")
                },
                WAIT,
            )
            .await
            .context("Bedrock lists and sees the Java player in this world")?;
        assert_eq!(self.bed.entity_id(), self.entity);
        Ok(())
    }

    async fn walk(&mut self, server: &Server, distance: f64) -> Result {
        let west = server.spawn_x - distance;
        let east = server.spawn_x + distance;
        self.java.move_to(west, 64., 0.5).await?;
        self.bed
            .wait_until(
                |s| {
                    s.entities
                        .get(&self.java.entity_id())
                        .is_some_and(|p| (p.position[0] - west).abs() < 0.1)
                },
                WAIT,
            )
            .await
            .context("Bedrock sees Java walk west")?;
        self.bed.move_to(east, 64., 0.5).await?;
        self.java.wait_for(
            |e| matches!(e, BotEvent::EntityMoved { uuid, entity_id, position }
                if *uuid == self.player && *entity_id == self.entity && (position[0] - east).abs() < 0.1),
            WAIT,
        ).await.context("Java sees Bedrock walk east")?;
        until(|| {
            let players = server.engine.online_players();
            players.len() == 2
                && players.iter().any(|p| {
                    p.uuid == self.player && p.name == ".Walker" && (p.x - east).abs() < 0.1
                })
                && players.iter().any(|p| {
                    p.uuid == self.java.uuid() && p.name == "Walker" && (p.x - west).abs() < 0.1
                })
        })
        .await
    }

    async fn departed(&mut self) -> Result {
        self.java
            .wait_for(
                |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&self.entity)),
                WAIT,
            )
            .await
            .context("Java loses the departing Bedrock player")?;
        Ok(())
    }

    async fn travel(
        &mut self,
        edge: &Edge,
        seats: &Authority,
        from: &Server,
        to: &Server,
    ) -> Result {
        // Send Bedrock ahead so both clients can check that the other has
        // left, before the Java connection follows into the new world.
        let replica = &to.backend.replica;
        // Measure the client's spawn notification independently of the
        // control plane's proof. Neither event implies the other arrived.
        let mut events = self.bed.events().resubscribe();
        let start = Instant::now();
        let arrived = async {
            next_spawn(&mut events).await?;
            Result::Ok(start.elapsed())
        };
        let (moved, seen) = tokio::join!(
            edge.switches.switch(self.player, replica),
            timeout(WAIT, arrived),
        );
        moved.context("Bedrock arrival proof")?;
        let bedrock = seen.context("Bedrock sees destination spawn")??;
        self.departed().await?;
        self.bed
            .wait_until(
                |s| {
                    s.dimension == 0
                        && (s.position[0] - to.spawn_x).abs() < 0.1
                        && !s.players.contains_key(&self.java.uuid())
                        && !s.entities.contains_key(&self.java.entity_id())
                },
                WAIT,
            )
            .await
            .context("Bedrock clears the previous world's actors and list")?;
        let mut events = self.java.events().resubscribe();
        let start = Instant::now();
        let arrived = async {
            while !matches!(events.recv().await?, BotEvent::Reconfigured { .. }) {}
            Result::Ok(start.elapsed())
        };
        let (moved, seen) = tokio::join!(
            edge.switches.switch(self.java.uuid(), replica),
            timeout(WAIT, arrived),
        );
        moved.context("Java arrival proof")?;
        let java = seen.context("Java confirms destination position")??;
        eprintln!(
            "Switch to x={} took {:.1?} for Bedrock and {:.1?} for Java",
            to.spawn_x, bedrock, java,
        );
        seated(edge, seats, to).await?;
        until(|| from.engine.online_players().is_empty()).await?;
        self.together(to).await?;
        self.walk(to, 1.).await
    }
}

async fn authenticated(
    proxy: Proxy,
    node: &Node,
    store: &Store,
    root: &Path,
) -> Result<(Proxy, tokio::task::JoinHandle<std::io::Result<()>>)> {
    let (router, token) = local_authority(store.clone(), node.network, InstanceId::generate());
    let control = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = format!("http://{}", control.local_addr()?);
    let api = tokio::spawn(async move { axum::serve(control, router).await });
    let edge = proxy
        .with_sanctions(EdgeConfig {
            network: node.network,
            endpoint,
            token,
            data_dir: root.join("edge"),
            freshness: Duration::from_secs(15),
            address_key: [31; 32],
            channels: Default::default(),
        })
        .await?;
    Ok((edge, api))
}

struct Network<'a> {
    store: &'a Store,
    id: atoll_types::NetworkId,
}

/// Run a mixed visit with two managed servers, refreshing their leases
/// through both moves. Each scenario must bring both clients back home.
async fn mixed_visit(
    second_lobby: bool,
    locale: &str,
    check: impl AsyncFnOnce(&mut Pair, &Edge, &Authority, &Server, &Server, Network<'_>) -> Result,
) -> Result {
    mixed_visit_to(Distro::Lobby, second_lobby, locale, check).await
}

async fn mixed_visit_to(
    distro: Distro,
    second_lobby: bool,
    locale: &str,
    check: impl AsyncFnOnce(&mut Pair, &Edge, &Authority, &Server, &Server, Network<'_>) -> Result,
) -> Result {
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("control"))?;
    let (node, first, second) = assignments(&store)?;
    let key = secret()?;
    let lobby = Server::start(&root.path().join("lobby"), &key, first, 0).await?;
    // Both assignments are managed lobbies, so neither has a game phase.
    // Direct moves can hide the second from lobby routing. Party follow
    // needs both worlds advertised as eligible places to meet.
    let folder = root.path().join("game");
    let mut game = Server::start_in(&folder, &key, second, 32, distro.settings()).await?;
    game.backend.lobby = second_lobby;
    timeout(WAIT, report(&node, &store, [&lobby, &game])).await??;
    let seats = Authority::managed(store.clone(), node.network);
    let (mut publish, directory) =
        DirectoryPublisher::new(Snapshot::new(1, vec![lobby.backend.clone()])?);
    let proxy = Proxy::new(
        offline(),
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone());
    let (proxy, api) = authenticated(proxy, &node, &store, root.path()).await?;
    let proxy = proxy.with_chat(node.network, Default::default())?;
    let (edge, address) = listen(proxy, root.path()).await?;
    let run = async {
        let entry = bedrock::server_info(address).await?;
        assert_eq!(entry.name, offline().motd);
        assert_eq!(entry.level, "Atoll");
        assert_eq!(entry.protocol, bedrock::PROTOCOL_VERSION);
        assert_eq!(entry.version, "1.26.71");
        assert_eq!(entry.game_type, 2);
        assert_eq!(entry.max_players, offline().max_players);
        assert_eq!(entry.players, 0);
        let mut pair = Pair::join(&edge, address, &lobby, locale).await?;
        seated(&edge, &seats, &lobby).await?;
        // The loopback bot signs its own claims. Neither its chosen UUID
        // nor the Java account with the same display name may own this visit.
        assert_ne!(pair.player, pair.bed.uuid());
        assert!(edge.switches.identity(pair.bed.uuid()).is_none());
        let java = edge
            .switches
            .identity(pair.java.uuid())
            .ok_or("missing Java login")?;
        let bed = edge
            .switches
            .identity(pair.player)
            .ok_or("missing Bedrock login")?;
        assert_ne!(java.0, bed.0);
        assert_ne!(java.1, bed.1);
        assert_eq!(bedrock::server_info(address).await?.players, 2);
        pair.together(&lobby).await?;
        publish.replace(Snapshot::new(
            2,
            vec![lobby.backend.clone(), game.backend.clone()],
        )?)?;

        check(
            &mut pair,
            &edge,
            &seats,
            &lobby,
            &game,
            Network {
                store: &store,
                id: node.network,
            },
        )
        .await?;
        assert!(
            edge.metrics
                .render_prometheus()
                .contains("atoll_proxy_logins_total 2\n")
        );
        pair.bed.disconnect().await?;
        pair.java.disconnect().await?;
        until(|| edge.switches.occupied().is_empty() && lobby.engine.online_players().is_empty())
            .await?;
        Result::Ok(())
    };
    let refresh = async {
        loop {
            sleep(control::RUNTIME_LEASE / 3).await;
            report(&node, &store, [&lobby, &game]).await?;
        }
    };
    let result = tokio::select! {
        result = timeout(Duration::from_secs(120), run) => result.unwrap_or_else(|e| Err(e.into())),
        result = refresh => result,
    };
    drop(edge);
    api.abort();
    timeout(WAIT, game.engine.shutdown()).await??;
    timeout(WAIT, lobby.engine.shutdown()).await??;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_walks_past_java_and_returns_on_the_same_connection() -> Result {
    mixed_visit(false, "en_US", async |pair, edge, seats, lobby, game, _| {
        // A refused admission must leave the original world usable.
        game.refuse.store(true, Ordering::SeqCst);
        assert_eq!(
            edge.switches
                .switch(pair.player, &game.backend.replica)
                .await,
            Err(SwitchError::Unavailable)
        );
        assert!(!game.refuse.load(Ordering::SeqCst));
        seated(edge, seats, lobby).await?;
        pair.walk(lobby, 1.).await?;
        pair.travel(edge, seats, lobby, game).await?;
        pair.travel(edge, seats, game, lobby).await?;

        // A loss after cutover needs fresh fallback and one seat per player.
        let mut events = pair.bed.events().resubscribe();
        let start = Instant::now();
        game.lose_proof.store(true, Ordering::SeqCst);
        assert_eq!(
            edge.switches
                .switch(pair.player, &game.backend.replica)
                .await,
            Err(SwitchError::Unavailable)
        );
        assert!(!game.lose_proof.load(Ordering::SeqCst));
        timeout(WAIT, next_spawn(&mut events))
            .await
            .context("game spawn before proof loss")??;
        timeout(WAIT, next_spawn(&mut events))
            .await
            .context("return to lobby after proof loss")??;
        pair.departed().await?;
        seated(edge, seats, lobby).await?;
        until(|| game.engine.online_players().is_empty()).await?;
        pair.together(lobby).await?;
        eprintln!(
            "Both players see each other after lost proof in {:.1?}",
            start.elapsed()
        );
        // Different positions rule out a stale observation from the last visit.
        pair.walk(lobby, 2.).await?;
        Ok(())
    })
    .await
}

// Control closes the match of a stored result while its players are still
// inside. Java reads the text of that kick, Bedrock only its code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_match_sends_its_bedrock_player_back_to_the_lobby() -> Result {
    mixed_visit_to(
        Distro::Arena,
        false,
        "en_US",
        async |pair, edge, seats, lobby, game, _| {
            let id = game
                .engine
                .create_match(MatchTemplate {
                    map: "courtyard".into(),
                    map_id: None,
                    revision: 1,
                    snapshot: None,
                })
                .await?
                .id;
            game.engine.start_match(id)?;
            game.engine.place_player(pair.player, id)?;
            let mut events = pair.bed.events().resubscribe();
            edge.switches
                .switch(pair.player, &game.backend.replica)
                .await
                .context("Bedrock enters the match")?;
            timeout(WAIT, next_spawn(&mut events))
                .await
                .context("spawn in the match")??;
            pair.departed().await?;
            let player = pair.player;
            let (_, inside) = game
                .engine
                .commands()
                .try_enqueue(move |ctx| ctx.game_actions(id).map(|g| g.recipient(player)))?
                .wait()
                .await?;
            assert_eq!(inside, Some(true));

            game.engine.close_match(id).await?;
            timeout(WAIT, next_spawn(&mut events))
                .await
                .context("return to the lobby after the match closed")??;
            seated(edge, seats, lobby).await?;
            until(|| game.engine.online_players().is_empty()).await?;
            pair.together(lobby).await?;
            pair.walk(lobby, 1.).await
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_waits_for_a_lobby_and_cancels_the_ticket() -> Result {
    let root = tempfile::tempdir()?;
    let seats = Authority::standalone();
    let proxy = Proxy::new(
        offline(),
        secret()?,
        Arc::new(StaticDirectory::new(Vec::new())?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone());
    let (edge, address) = listen(proxy, root.path()).await?;
    let wrong_version = bedrock::Bot::connect(
        address,
        bedrock::BotOptions {
            protocol: bedrock::PROTOCOL_VERSION - 1,
            ..bedrock::BotOptions::named("Waiting")
        },
    )
    .await;
    assert!(
        matches!(wrong_version, Err(bedrock::Error::Disconnected(ref reason))
        if reason.contains("Bedrock") && reason.contains("26.70"))
    );
    assert!(seats.inspect_queues()?.tickets.is_empty());

    let mut first = bedrock::Bot::connect(address, bedrock::BotOptions::named("First")).await?;
    until(|| seats.inspect_queues().is_ok_and(|q| q.queued == 1)).await?;
    first
        .wait_until(
            |s| s.chat.iter().any(|line| line.contains("Position 1.")),
            WAIT,
        )
        .await?;
    let mut phone = bedrock::Bot::connect(address, bedrock::BotOptions::named("Waiting")).await?;
    until(|| seats.inspect_queues().is_ok_and(|q| q.queued == 2)).await?;
    phone
        .wait_for(
            |e| {
                matches!(e, bedrock::Event::Chat { text }
                if text.contains("Position 2.") && text.contains("/cancel"))
            },
            WAIT,
        )
        .await
        .context("Bedrock displays the second place and cancel command")?;
    first.command("/cancel").await?;
    first
        .wait_for(
            |e| matches!(e, bedrock::Event::Disconnected(reason) if reason == "Cancelled"),
            WAIT,
        )
        .await?;
    phone
        .wait_for(
            |e| {
                matches!(e, bedrock::Event::Chat { text }
            if text.contains("Position 1.") && text.contains("/cancel"))
            },
            WAIT,
        )
        .await
        .context("the same Bedrock player moves from second to first")?;
    until(|| seats.inspect_queues().is_ok_and(|q| q.queued == 1)).await?;
    // Neither another login for the same account nor draining the proxy
    // should take the first client's place or disable its cancel command.
    let duplicate = bedrock::Bot::connect(address, bedrock::BotOptions::named("Waiting")).await;
    assert!(
        matches!(duplicate, Err(bedrock::Error::Disconnected(ref reason))
        if reason.contains("previous connection"))
    );
    assert_eq!(edge.switches.start_drain().len(), 1);
    let joining = timeout(
        WAIT,
        bedrock::Bot::connect(address, bedrock::BotOptions::named("Later")),
    )
    .await?;
    assert!(joining.is_err());
    assert_eq!(seats.inspect_queues()?.queued, 1);
    phone.command("/cancel").await?;
    phone
        .wait_for(
            |e| matches!(e, bedrock::Event::Disconnected(reason) if reason == "Cancelled"),
            WAIT,
        )
        .await
        .context("Bedrock sees cancellation while the proxy drains")?;
    until(|| seats.inspect_queues().is_ok_and(|q| q.tickets.is_empty())).await?;
    until(|| edge.switches.start_drain().is_empty()).await?;
    assert_eq!(seats.inspect()?.occupied, 0);
    Ok(())
}
