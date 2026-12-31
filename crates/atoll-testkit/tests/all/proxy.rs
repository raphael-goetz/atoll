//! Loopback Java and Bedrock sessions crossing a real proxy and the embedded server.

#[path = "proxy/bedrock.rs"]
pub(crate) mod bedrock;
#[path = "proxy/busy_store.rs"]
mod busy_store;
#[path = "proxy/lobby_burst.rs"]
mod lobby_burst;
#[path = "proxy/matchmaking.rs"]
mod matchmaking;
#[path = "proxy/observe.rs"]
mod observe;
#[path = "proxy/pack_benchmark.rs"]
mod pack_benchmark;
#[path = "proxy/packs.rs"]
mod packs;
#[path = "proxy/reservations.rs"]
mod reservations;
#[path = "proxy/rollout.rs"]
mod rollout;
#[path = "proxy/sanctions.rs"]
mod sanctions;
#[path = "proxy/scenes.rs"]
mod scenes;

use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

use atoll_observe::Registry;
use atoll_proxy::{
    Admission, AdmissionPolicy, AuthError, Backend, DirectoryPublisher, Profile, Property, Proxy,
    ProxyConfig, SessionVerifier, Snapshot, StaticDirectory, SwitchHandle, Verification,
};
use atoll_pumpkin::{Engine, EngineConfig, ForwardingConfig, RunningEngine};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions, PROTOCOL_VERSION, run_scenario};
use atoll_wire::{
    GAME_VERSION, LoginPacket, decode_login, decode_status_response, edge, ping, read_frame,
    serverbound, status_handshake_with_protocol, status_request, write_frame, write_varint,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, watch},
    task::AbortHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(5);
const ACCOUNT: Uuid = Uuid::from_u128(42);

fn secret() -> Result<String> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| "test secret generation failed")?;
    Ok(hex::encode(random))
}

async fn forwarded(test: impl AsyncFnOnce(&RunningEngine, String) -> Result) -> Result {
    with_trust(Ipv4Addr::LOCALHOST.into(), test).await
}

async fn with_trust(
    trusted: IpAddr,
    test: impl AsyncFnOnce(&RunningEngine, String) -> Result,
) -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let server = forwarded_engine(dir.path(), &key, trusted).await?;
    let result = timeout(Duration::from_secs(20), test(&server, key)).await;
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    result?
}

fn forwarded_config(root: &Path, key: &str, trusted: IpAddr) -> Result<EngineConfig> {
    std::fs::create_dir_all(root)?;
    let secret_file = root.join("forwarding.key");
    std::fs::write(&secret_file, format!("{key}\n"))?;
    Ok(EngineConfig {
        data_dir: root.join("server"),
        port: 0,
        online_mode: false,
        forwarding: Some(ForwardingConfig {
            secret_file,
            trusted_proxies: vec![trusted],
        }),
        april_fools: false,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    })
}

async fn forwarded_engine(root: &Path, key: &str, trusted: IpAddr) -> Result<RunningEngine> {
    Ok(Engine::start(forwarded_config(root, key, trusted)?).await?)
}

// Only a digest registered by the test client can authenticate this profile.
// "Stalled" simulates a session service that never completes its lookup.
#[derive(Default)]
struct Sessions {
    joined: OnceLock<String>,
    stalled: Notify,
}

impl SessionVerifier for Sessions {
    fn verify<'a>(&'a self, username: &'a str, server_hash: &'a str) -> Verification<'a> {
        Box::pin(async move {
            if username == "Stalled" {
                self.stalled.notify_one();
                return std::future::pending().await;
            }
            if username != "Verified" || self.joined.get().map(String::as_str) != Some(server_hash)
            {
                return Err(AuthError::Rejected);
            }
            Ok(Profile {
                id: ACCOUNT,
                name: username.to_owned(),
                properties: vec![Property {
                    name: "test".into(),
                    value: "signed".into(),
                    signature: Some("example".into()),
                }],
            })
        })
    }
}

struct Edge {
    addr: SocketAddr,
    listener: AbortHandle,
    metrics: Arc<Registry>,
    switches: SwitchHandle,
}

impl Drop for Edge {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

fn offline() -> ProxyConfig {
    ProxyConfig {
        listen: (Ipv4Addr::LOCALHOST, 0).into(),
        online_mode: false,
        motd: "Test lobby".into(),
        max_players: 37,
        compression_threshold: -1,
        ..Default::default()
    }
}

async fn start(
    backend: SocketAddr,
    key: String,
    config: ProxyConfig,
    sessions: Arc<Sessions>,
) -> Result<Edge> {
    let directory = StaticDirectory::new(vec![Backend::ready("lobby", 1, backend, 20)])?;
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(config, key, Arc::new(directory), sessions).await?;
    launch(listener, proxy)
}

fn launch(listener: TcpListener, proxy: Proxy) -> Result<Edge> {
    let addr = listener.local_addr()?;
    let metrics = proxy.metrics();
    let switches = proxy.switches();
    let listener = tokio::spawn(proxy.serve(listener)).abort_handle();
    Ok(Edge {
        addr,
        listener,
        metrics,
        switches,
    })
}

async fn chat_echo(bot: &mut Bot, message: &str) -> Result {
    bot.chat(message).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::Chat { text, .. } if text.contains(message)),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarded_compression_requires_explicit_proxy_opt_in() -> Result {
    forwarded(async |server, key| {
        for (name, enabled, threshold, expected) in [
            ("PlainEdge", false, 256, 0),
            ("ZlibEdge", true, 256, 1),
            ("DisabledEdge", true, -1, 0),
        ] {
            let config = ProxyConfig {
                backend_compression: enabled,
                compression_threshold: threshold,
                ..offline()
            };
            let edge = start(
                server.local_addr(),
                key.clone(),
                config,
                Arc::new(Sessions::default()),
            )
            .await?;
            let mut bot = Bot::connect(edge.addr, BotOptions::named(name)).await?;
            chat_echo(&mut bot, "forwarded").await?;
            assert!(
                edge.metrics.render_prometheus().lines().any(|line| line
                    == format!("atoll_proxy_compressed_backend_logins_total {expected}"))
            );
            bot.disconnect().await?;
        }
        Ok(())
    })
    .await
}

async fn switched(bot: &mut Bot, server: &RunningEngine) -> Result {
    let event = bot
        .wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
        .await?;
    assert_eq!(
        event,
        BotEvent::Reconfigured {
            entity_id: bot.entity_id()
        }
    );
    assert!(matches!(&*server.online_players(), [p] if p.uuid == bot.uuid()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_switch_keeps_serving_until_login_and_preserves_a_terminal_kick() -> Result {
    forwarded(async |lobby, key| {
        let dir = tempfile::tempdir()?;
        let game = forwarded_engine(dir.path(), &key, Ipv4Addr::LOCALHOST.into()).await?;
        let refusing = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let directory = StaticDirectory::new(vec![
            Backend::ready("lobby", 1, lobby.local_addr(), 10),
            Backend {
                lobby: false,
                ..Backend::ready("game", 1, game.local_addr(), 10)
            },
            Backend {
                lobby: false,
                ..Backend::ready("closed", 1, refusing.local_addr()?, 10)
            },
        ])?;
        let config = ProxyConfig {
            online_mode: true,
            switch_staff: vec![ACCOUNT],
            compression_threshold: 1,
            ..offline()
        };
        let listener = TcpListener::bind(config.listen).await?;
        let sessions = Arc::new(Sessions::default());
        let proxy = Proxy::new(config, key, Arc::new(directory), sessions.clone()).await?;
        let edge = launch(listener, proxy)?;
        let mut bot = Bot::connect_encrypted(edge.addr, BotOptions::named("Verified"), |hash| {
            assert!(sessions.joined.set(hash.to_owned()).is_ok());
        })
        .await?;
        assert_eq!(bot.uuid(), ACCOUNT);

        // Hold the destination after LoginStart. Only refuse it once a chat
        // round trip through the original lobby has actually completed.
        let pending = edge.switches.switch(ACCOUNT, "closed");
        let refusal = async {
            let (mut socket, _) = refusing.accept().await?;
            edge::handshake(&read_frame(&mut socket, None).await?)?;
            assert_eq!(
                edge::login_name(&read_frame(&mut socket, None).await?)?,
                "Verified"
            );
            chat_echo(&mut bot, "during preparation").await?;
            write_frame(&mut socket, edge::login_disconnect("Server stopped")?, None).await?;
            Ok::<_, Box<dyn Error>>(())
        };
        let (result, refusal) = tokio::join!(timeout(WAIT, pending), timeout(WAIT, refusal));
        refusal??;
        assert!(result?.is_err());
        chat_echo(&mut bot, "after refusal").await?;
        assert!(matches!(&*lobby.online_players(), [p] if p.uuid == ACCOUNT));

        bot.command("/server game").await?;
        switched(&mut bot, &game).await?;
        chat_echo(&mut bot, "after switch").await?;
        let [x, y, z] = bot.position();
        bot.move_to(x + 0.5, y, z).await?;
        timeout(WAIT, async {
            while !lobby.online_players().is_empty()
                || !game
                    .online_players()
                    .iter()
                    .any(|p| (p.x - x - 0.5).abs() < 0.01)
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(ping(edge.addr).await?.online_players, 1);
        assert!(
            edge.metrics
                .render_prometheus()
                .contains("atoll_proxy_switches_total 1\n")
        );

        let (_, found) = game
            .commands()
            .try_enqueue(|ctx| ctx.kick(ACCOUNT, "Banned by staff"))?
            .wait()
            .await?;
        assert!(found);
        bot.wait_for(
            |event| matches!(event, BotEvent::Disconnect { reason } if reason == "Banned by staff"),
            WAIT,
        )
        .await?;
        assert!(lobby.online_players().is_empty());
        game.shutdown().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_game_link_falls_back_then_limbo_retries_a_new_lobby_generation() -> Result {
    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let trusted = Ipv4Addr::LOCALHOST.into();
    let lobby = forwarded_engine(&dir.path().join("lobby"), &key, trusted).await?;
    let game = forwarded_engine(&dir.path().join("game"), &key, trusted).await?;
    // Cut both directions of the game connection without giving the engine
    // a chance to send its normal shutdown disconnect.
    let link = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let replica = Backend {
        lobby: false,
        ..Backend::ready("game", 1, link.local_addr()?, 10)
    };
    let endpoint = game.local_addr();
    let bridge = tokio::spawn(async move {
        let (mut edge, _) = link.accept().await?;
        let mut backend = TcpStream::connect(endpoint).await?;
        tokio::io::copy_bidirectional(&mut edge, &mut backend).await
    });
    let original = Backend::ready("lobby", 1, lobby.local_addr(), 10);
    let (mut publisher, directory) =
        DirectoryPublisher::new(Snapshot::new(1, vec![original.clone(), replica])?);
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let authority = atoll_control::admission::Authority::standalone();
    let proxy = Proxy::new(
        config,
        key.clone(),
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone());
    let edge = launch(listener, proxy)?;
    let mut bot = Bot::connect(edge.addr, BotOptions::named("Traveler")).await?;
    timeout(WAIT, edge.switches.switch(bot.uuid(), "game")).await??;
    switched(&mut bot, &game).await?;
    bridge.abort();
    assert!(bridge.await.is_err_and(|error| error.is_cancelled()));
    switched(&mut bot, &lobby).await?;
    chat_echo(&mut bot, "back in the lobby").await?;
    assert!(
        edge.metrics
            .render_prometheus()
            .contains("atoll_proxy_fallbacks_total 1\n")
    );

    // Each excluded replica points at a real, reachable engine. Accidentally
    // selecting even one would join that engine instead of entering limbo.
    let candidate = |name| Backend::ready(name, 1, endpoint, 10);
    publisher.replace(Snapshot::new(
        2,
        vec![
            original,
            Backend {
                ready: false,
                ..candidate("starting")
            },
            Backend {
                draining: true,
                ..candidate("draining")
            },
            Backend {
                protocol: PROTOCOL_VERSION - 1,
                ..candidate("incompatible")
            },
            Backend {
                connections: Some(10),
                ..candidate("full")
            },
            Backend {
                lobby: false,
                ..candidate("arena")
            },
        ],
    )?)?;
    timeout(Duration::from_secs(10), lobby.shutdown()).await??;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
        WAIT,
    ).await?;
    assert!(
        edge.metrics
            .render_prometheus()
            .contains("atoll_proxy_limbo_players 1\n")
    );
    assert_eq!(authority.inspect_queues()?.queued, 1);
    assert_eq!(authority.inspect()?.occupied, 0);
    let next = forwarded_engine(&dir.path().join("replacement"), &key, trusted).await?;
    publisher.replace(Snapshot::new(
        3,
        vec![Backend::ready("lobby", 2, next.local_addr(), 10)],
    )?)?;
    switched(&mut bot, &next).await?;
    chat_echo(&mut bot, "new lobby generation").await?;
    assert!(
        edge.metrics
            .render_prometheus()
            .contains("atoll_proxy_limbo_players 0\n")
    );
    assert!(authority.inspect_queues()?.tickets.is_empty());
    assert_eq!(authority.inspect()?.occupied, 1);
    assert!(
        edge.metrics
            .render_prometheus()
            .contains("atoll_proxy_queue_releases_total 1\n")
    );
    assert_eq!(ping(edge.addr).await?.online_players, 1);
    bot.disconnect().await?;
    tokio::try_join!(next.shutdown(), game.shutdown())?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_a_game_address_waits_for_a_lobby_instead_of_starting_another_round() -> Result {
    released_player_waits(true, "Waiting for a lobby").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_a_game_queues_for_its_address_again_without_a_lobby() -> Result {
    released_player_waits(false, "Getting your game ready").await
}

/// A round ends while no server is up. The lobby, if there is one, starts later.
async fn released_player_waits(lobby: bool, message: &str) -> Result {
    use atoll_control::{
        admission::Authority,
        queues::{QueuePolicy, RoomPolicy},
    };

    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let game = forwarded_engine(dir.path(), &key, Ipv4Addr::LOCALHOST.into()).await?;
    let group = atoll_types::GroupId::generate();
    let authority = Authority::standalone();
    authority.configure_queues(QueuePolicy {
        rooms: vec![RoomPolicy {
            host: "arena.example".into(),
            group,
            minimum: 1,
            shorten_at: 1,
            capacity: 1,
            countdown_seconds: 0,
            short_seconds: 0,
            matchmaking: None,
        }],
        lobby: lobby.then(atoll_types::GroupId::generate),
        ..Default::default()
    })?;
    let backend = Backend {
        lobby: false,
        routing_group: group.to_string(),
        ..Backend::ready("arena", 1, game.local_addr(), 1)
    };
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(StaticDirectory::new(vec![backend])?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone());
    let edge = launch(listener, proxy)?;
    let mut bot = Bot::connect(
        edge.addr,
        BotOptions {
            host: Some("arena.example".into()),
            ..BotOptions::named("Visitor")
        },
    )
    .await?;
    switched(&mut bot, &game).await?;
    chat_echo(&mut bot, "in the game").await?;
    assert!(authority.inspect_queues()?.tickets.is_empty());
    // The game releases the player, with no free lobby anywhere.
    timeout(Duration::from_secs(10), game.shutdown()).await??;
    bot.wait_for(
        |event| matches!(event, BotEvent::SystemMessage(text) if text.contains(message)),
        WAIT,
    )
    .await?;
    let queues = authority.inspect_queues()?;
    assert_eq!(queues.tickets.len(), 1);
    assert_eq!(queues.tickets[0].room, (!lobby).then_some(group));
    bot.disconnect().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_policy_and_directory_changes_gate_new_and_existing_sessions() -> Result {
    struct Access(watch::Receiver<bool>);
    impl AdmissionPolicy for Access {
        fn subscribe<'a>(&'a self, _: Uuid, _: &'a Backend) -> Admission<'a> {
            Box::pin(std::future::ready(self.0.clone()))
        }
    }

    forwarded(async |server, key| {
        let lobby = Backend::ready("lobby", 1, server.local_addr(), 1);
        let mut starting = Backend::ready("starting", 1, server.local_addr(), 2);
        starting.ready = false;
        let (mut publisher, directory) = DirectoryPublisher::new(Snapshot::new(
            1, vec![starting, lobby.clone()],
        )?);
        let (allow, access) = watch::channel(true);
        let config = offline();
        let listener = TcpListener::bind(config.listen).await?;
        let proxy = Proxy::new(config, key, Arc::new(directory), Arc::new(Sessions::default()))
            .await?.with_policy(Arc::new(Access(access)));
        let edge = launch(listener, proxy)?;
        let mut player = Bot::connect(edge.addr, BotOptions::named("Session")).await?;
        let limited = Bot::connect(edge.addr, BotOptions::named("Extra")).await;
        assert!(matches!(limited, Err(BotError::Disconnected(ref reason)) if reason == "Backend unavailable"));
        allow.send_replace(false);
        player.wait_for(|event| matches!(event, BotEvent::Disconnect { .. }), WAIT).await?;
        let denied = Bot::connect(edge.addr, BotOptions::named("Session")).await;
        assert!(matches!(denied, Err(BotError::Disconnected(ref reason)) if reason == "Access denied"));
        publisher.replace(Snapshot::new(3, vec![])?)?;
        allow.send_replace(true);
        let removed = Bot::connect(edge.addr, BotOptions::named("Session")).await;
        assert!(matches!(removed, Err(BotError::Disconnected(ref reason)) if reason == "Backend unavailable"));
        publisher.replace(Snapshot::new(4, vec![Backend { generation: 2, ..lobby }])?)?;
        Bot::connect(edge.addr, BotOptions::named("NewSession")).await?.disconnect().await?;
        Ok(())
    }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_chat_survives_oversized_and_slow_logins() -> Result {
    forwarded(async |server, key| {
        let config = ProxyConfig {
            login_timeout_ms: 1500,
            ..offline()
        };
        let proxy = start(server.local_addr(), key, config, Arc::default()).await?;
        let speaker = Bot::connect(proxy.addr, BotOptions::named("Speaker")).await?;
        let mut listener = Bot::connect(proxy.addr, BotOptions::named("Listener")).await?;
        assert_eq!(speaker.compression_threshold(), None);
        assert_eq!(speaker.uuid(), Profile::offline("Speaker").id);
        assert!(
            server
                .online_players()
                .iter()
                .any(|p| p.uuid == speaker.uuid())
        );
        assert_eq!(ping(proxy.addr).await?.online_players, 2);

        // Neither connection sends a complete frame. The oversized length must
        // fail immediately without waiting for the rest of the advertised data.
        let mut slow = TcpStream::connect(proxy.addr).await?;
        slow.write_all(&[0x80]).await?;
        let mut oversized = TcpStream::connect(proxy.addr).await?;
        let mut length = Vec::new();
        write_varint(&mut length, 4097)?;
        oversized.write_all(&length).await?;
        let mut byte = [0];
        assert_eq!(
            timeout(Duration::from_secs(1), oversized.read(&mut byte)).await??,
            0
        );
        speaker.chat("hello across the proxy").await?;
        listener.wait_for(
            |e| matches!(e, BotEvent::Chat { text, .. } if text.contains("hello across the proxy")),
            WAIT,
        ).await?;
        assert_eq!(timeout(WAIT, slow.read(&mut byte)).await??, 0);
        assert_eq!(ping(proxy.addr).await?.online_players, 2);
        speaker.disconnect().await?;
        listener.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_compressed_play_continues_during_a_stalled_verification() -> Result {
    forwarded(async |server, key| {
        let config = ProxyConfig {
            online_mode: true,
            compression_threshold: 1,
            login_timeout_ms: 1500,
            ..offline()
        };
        let sessions = Arc::new(Sessions::default());
        let proxy = start(server.local_addr(), key, config, sessions.clone()).await?;
        let rejected =
            Bot::connect_encrypted(proxy.addr, BotOptions::named("Verified"), |_| {}).await;
        assert!(matches!(rejected, Err(BotError::Disconnected(_))));
        assert!(server.online_players().is_empty());

        let mut bot = Bot::connect_encrypted(proxy.addr, BotOptions::named("Verified"), |hash| {
            assert!(!hash.is_empty());
            assert!(sessions.joined.set(hash.to_owned()).is_ok());
        })
        .await?;
        assert_eq!(bot.uuid(), ACCOUNT);
        assert_eq!(bot.compression_threshold(), Some(1));
        assert!(
            matches!(&*server.online_players(), [p] if p.uuid == ACCOUNT && p.name == "Verified")
        );

        let stalled = Bot::connect_encrypted(proxy.addr, BotOptions::named("Stalled"), |_| {});
        let activity = async {
            timeout(WAIT, sessions.stalled.notified()).await?;
            bot.command("/list").await?;
            bot.wait_for(
                |e| matches!(e, BotEvent::SystemMessage(text) if text.contains("Verified")),
                WAIT,
            )
            .await?;
            Ok::<_, Box<dyn Error>>(())
        };
        let (stalled, activity) = tokio::join!(timeout(WAIT, stalled), activity);
        activity?;
        assert!(matches!(
            stalled?,
            Err(BotError::Wire(_) | BotError::Disconnected(_))
        ));
        assert_eq!(ping(proxy.addr).await?.online_players, 1);
        bot.disconnect().await?;
        // A peer can observe EOF just before the proxy records its final outcome.
        timeout(WAIT, async {
            loop {
                let metrics = proxy.metrics.render_prometheus();
                if metrics.contains("atoll_proxy_failures_timeout_total 1\n") {
                    assert!(metrics.contains("atoll_proxy_logins_total 1\n"));
                    assert!(metrics.contains("atoll_proxy_failures_auth_total 1\n"));
                    assert!(metrics.lines().any(|line| {
                        line.strip_prefix("atoll_proxy_client_bytes_in_total ")
                            .and_then(|count| count.parse::<u64>().ok())
                            .is_some_and(|count| count > 0)
                    }));
                    assert!(!metrics.contains("Verified"));
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn adjacent_versions_get_status_and_a_localized_login_rejection() -> Result {
    timeout(WAIT, async {
        let unused = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let proxy = start(unused.local_addr()?, secret()?, offline(), Arc::default()).await?;
        for version in [PROTOCOL_VERSION - 1, PROTOCOL_VERSION + 1] {
            let mut socket = TcpStream::connect(proxy.addr).await?;
            let request = status_handshake_with_protocol("localhost", proxy.addr.port(), version)?;
            write_frame(&mut socket, request, None).await?;
            write_frame(&mut socket, status_request()?, None).await?;
            let status = decode_status_response(&read_frame(&mut socket, None).await?)?;
            assert_eq!(status.protocol, PROTOCOL_VERSION);
            assert_eq!(status.version, GAME_VERSION);
            assert_eq!(status.motd, "Test lobby");
            assert_eq!(status.max_players, 37);
            assert_eq!(status.online_players, 0);

            let mut socket = TcpStream::connect(proxy.addr).await?;
            let request = serverbound::login_handshake("localhost", proxy.addr.port(), version)?;
            write_frame(&mut socket, request, None).await?;
            let rejection = read_frame(&mut socket, None).await?;
            assert!(matches!(
                decode_login(&rejection)?,
                LoginPacket::Disconnect(_)
            ));
            let json = String::from_utf8_lossy(&rejection);
            assert!(json.contains("multiplayer.disconnect.incompatible"));
            assert!(json.contains(GAME_VERSION));
        }
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_rejects_a_backend_that_never_requests_forwarding() -> Result {
    run_scenario(async |server| {
        let proxy = start(server.local_addr(), secret()?, offline(), Arc::default()).await?;
        let login = Bot::connect(proxy.addr, BotOptions::named("Visitor")).await;
        assert!(matches!(login, Err(BotError::Disconnected(_))));
        assert!(server.online_players().is_empty());
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_checks_the_forwarded_player_and_spectator_role_before_confirmation() -> Result {
    use atoll_pumpkin::ManagedArrival;
    use atoll_types::{PlayerId, Timestamp};

    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let config = forwarded_config(dir.path(), &key, Ipv4Addr::LOCALHOST.into())?;
    let (loaded, mut confirmations) = tokio::sync::mpsc::channel(2);
    // Inject only the result of the authenticated preface. Both attempts
    // still require genuine Velocity authentication and the Java load ACK.
    let gate: Arc<atoll_pumpkin::AdmissionGate> = Arc::new(move |_, _| {
        let loaded = loaded.clone();
        Box::pin(async move {
            let epoch = atoll_types::players::SessionEpoch::generate();
            Ok(ManagedArrival {
                slot: None,
                epoch,
                player: PlayerId(Profile::offline("Observer").id),
                spectator: true,
                expires_at: Timestamp::now().checked_add(WAIT).unwrap(),
                confirm: Box::pin(
                    async move { loaded.try_send(epoch).map_err(std::io::Error::other) },
                ),
            })
        })
    });
    let server = Engine::start_managed(config, gate).await?;
    let edge = start(server.local_addr(), key, offline(), Arc::default()).await?;
    let mut other = Bot::connect(edge.addr, BotOptions::named("Other")).await?;
    other
        .wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
            WAIT,
        )
        .await?;
    assert!(server.online_players().is_empty());
    assert!(confirmations.try_recv().is_err());
    other.disconnect().await?;
    let observer = Bot::connect(edge.addr, BotOptions::named("Observer")).await?;
    let epoch = timeout(WAIT, confirmations.recv()).await?.unwrap();
    let (menus, _events) = server.install_menus();
    assert_eq!(
        menus.arrival(PlayerId(Profile::offline("Observer").id)),
        Some(epoch)
    );
    let metrics = server.sample_runtime_metrics().await?;
    assert_eq!((metrics.players, metrics.participants), (1, 0));
    observer.disconnect().await?;
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn matching_key_does_not_authorize_an_untrusted_proxy_address() -> Result {
    with_trust(Ipv6Addr::LOCALHOST.into(), async |server, key| {
        let proxy = start(server.local_addr(), key, offline(), Arc::default()).await?;
        let login = Bot::connect(proxy.addr, BotOptions::named("Untrusted")).await;
        assert!(matches!(login, Err(BotError::Disconnected(_))));
        assert!(server.online_players().is_empty());
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backend_refuses_missing_mismatched_and_forged_forwarding() -> Result {
    forwarded(async |server, _key| {
        assert!(server.connect_java().is_err());
        let addr = server.local_addr();
        enum Reply {
            Unsolicited,
            Missing,
            WrongId,
            InvalidMac,
            EarlyAck,
        }
        for reply in [
            Reply::Unsolicited,
            Reply::Missing,
            Reply::WrongId,
            Reply::InvalidMac,
            Reply::EarlyAck,
        ] {
            let mut socket = TcpStream::connect(addr).await?;
            let handshake =
                serverbound::login_handshake("localhost", addr.port(), PROTOCOL_VERSION)?;
            write_frame(&mut socket, handshake, None).await?;
            let id = if matches!(reply, Reply::Unsolicited) {
                0
            } else {
                let start = serverbound::login_start("Direct", Uuid::nil())?;
                write_frame(&mut socket, start, None).await?;
                let (id, version) = edge::forwarding_query(&read_frame(&mut socket, None).await?)?;
                assert_eq!(version, 4);
                id
            };
            let (response, expected) = match reply {
                Reply::Unsolicited | Reply::WrongId => (
                    edge::plugin_response(id ^ 1, None)?,
                    "Unexpected Velocity response",
                ),
                Reply::Missing => (
                    edge::plugin_response(id, None)?,
                    "No response data received",
                ),
                Reply::InvalidMac => (
                    edge::plugin_response(id, Some(vec![0; 32]))?,
                    "Unable to verify player details",
                ),
                Reply::EarlyAck => (
                    serverbound::login_acknowledged()?,
                    "Unexpected login acknowledgement",
                ),
            };
            write_frame(&mut socket, response, None).await?;
            let rejected = decode_login(&read_frame(&mut socket, None).await?)?;
            assert_eq!(rejected, LoginPacket::Disconnect(expected.into()));
        }
        // A syntactically valid response, signed with a different key.
        let wrong_key = start(addr, secret()?, offline(), Arc::default()).await?;
        let login = Bot::connect(wrong_key.addr, BotOptions::named("Forged")).await;
        assert!(matches!(login, Err(BotError::Disconnected(_))));
        assert!(server.online_players().is_empty());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn limbo_updates_local_position_and_accepts_cancellation() -> Result {
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let authority = atoll_control::admission::Authority::standalone();
    let proxy = Proxy::new(
        config,
        secret()?,
        Arc::new(StaticDirectory::new(Vec::new())?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone());
    let edge = launch(listener, proxy)?;
    let mut first = Bot::connect(edge.addr, BotOptions::named("First")).await?;
    let mut second = Bot::connect(edge.addr, BotOptions::named("Second")).await?;
    second
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Position 2.")),
            WAIT,
        )
        .await?;
    assert_eq!(authority.inspect_queues()?.queued, 2);
    assert_eq!(authority.inspect()?.held, 0);
    let repeated = second
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Position ")),
            Duration::from_millis(2200),
        )
        .await;
    assert!(matches!(repeated, Err(BotError::Timeout(_))));
    first.command("/cancel").await?;
    first
        .wait_for(
            |event| matches!(event, BotEvent::Disconnect { reason } if reason == "Cancelled"),
            WAIT,
        )
        .await?;
    second
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Position 1.")),
            Duration::from_secs(15),
        )
        .await?;
    let view = authority.inspect_queues()?;
    assert_eq!(view.tickets.len(), 1);
    assert_eq!(view.tickets[0].rank, Some(1));
    second.disconnect().await?;
    Ok(())
}

/// The queue of a mode can refuse a player, for example for a match that has
/// just lost its server. The refusal leads to a lobby and not out of the network.
#[tokio::test]
async fn a_player_whom_a_mode_refuses_waits_for_a_lobby() -> Result {
    use atoll_control::{
        admission::Authority,
        queues::{QueuePolicy, RoomPolicy},
    };

    let authority = Authority::standalone();
    authority.configure_queues(QueuePolicy {
        capacity: 2,
        rooms: vec![RoomPolicy {
            matchmaking: None,
            host: "arena.example".into(),
            group: atoll_types::GroupId::generate(),
            minimum: 1,
            shorten_at: 1,
            capacity: 1,
            countdown_seconds: 10,
            short_seconds: 5,
        }],
        ..Default::default()
    })?;
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        secret()?,
        Arc::new(StaticDirectory::new(Vec::new())?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone());
    let edge = launch(listener, proxy)?;
    let placed = |event: &BotEvent| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby"));
    let mut bot = Bot::connect(edge.addr, BotOptions::named("Returning")).await?;
    bot.wait_for(placed, WAIT).await?;
    bot.disconnect().await?;
    timeout(WAIT, async {
        while authority.inspect_queues()?.retained != 1 {
            sleep(Duration::from_millis(10)).await;
        }
        Result::<_>::Ok(())
    })
    .await??;
    // The place in the other queue makes the mode refuse this player.
    let options = BotOptions {
        host: Some("arena.example".into()),
        ..BotOptions::named("Returning")
    };
    let mut bot = Bot::connect(edge.addr, options).await?;
    bot.wait_for(placed, WAIT).await?;
    assert_eq!(authority.inspect_queues()?.queued, 1);
    // One player fills the mode's queue, and the next one finds it full.
    let to_mode = |name: &str| BotOptions {
        host: Some("arena.example".into()),
        ..BotOptions::named(name)
    };
    let mut first = Bot::connect(edge.addr, to_mode("First")).await?;
    first
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text)
                if text.contains("Your game starts in ") && text.contains("/cancel") && !text.contains("Position ")),
            WAIT,
        )
        .await?;
    let mut second = Bot::connect(edge.addr, to_mode("Second")).await?;
    second
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("This mode is full")),
            WAIT,
        )
        .await?;
    second.wait_for(placed, WAIT).await?;
    // The lobby is now full too. Neither a fallback nor a direct login
    // should promise a place before the kick.
    for (host, name) in [("arena.example", "Third"), ("localhost", "Fourth")] {
        timeout(WAIT, async {
            use atoll_wire::{ConfigPacket, PlayPacket, decode_config, decode_play};

            // Read through the kick without writing play replies to a
            // connection that the proxy may already have closed.
            let mut socket = TcpStream::connect(edge.addr).await?;
            let hello = serverbound::login_handshake(host, edge.addr.port(), PROTOCOL_VERSION)?;
            write_frame(&mut socket, hello, None).await?;
            write_frame(
                &mut socket,
                serverbound::login_start(name, Uuid::nil())?,
                None,
            )
            .await?;
            assert!(matches!(
                decode_login(&read_frame(&mut socket, None).await?)?,
                LoginPacket::Success { .. }
            ));
            write_frame(&mut socket, serverbound::login_acknowledged()?, None).await?;
            write_frame(&mut socket, serverbound::client_information()?, None).await?;
            while !matches!(
                decode_config(&read_frame(&mut socket, None).await?)?,
                ConfigPacket::Finish
            ) {}
            write_frame(&mut socket, serverbound::finish_configuration()?, None).await?;
            loop {
                match decode_play(&read_frame(&mut socket, None).await?)? {
                    PlayPacket::SystemMessage(text) => {
                        assert!(!text.contains("This mode is full"), "{text}")
                    }
                    PlayPacket::Disconnect(reason) => {
                        assert_eq!(reason, "Queue full or locked");
                        break;
                    }
                    _ => {}
                }
            }
            Result::Ok(())
        })
        .await??;
    }
    first.disconnect().await?;
    second.disconnect().await?;
    bot.disconnect().await?;
    Ok(())
}

/// An expired ticket costs at most the place in the queue.
#[tokio::test]
async fn a_player_whose_ticket_expired_stays_and_gets_a_new_one() -> Result {
    use std::sync::atomic::{AtomicU64, Ordering};

    use atoll_control::admission::Authority;
    use atoll_routing::seats::Limits;
    use atoll_types::Timestamp;

    let offset = Arc::new(AtomicU64::default());
    let clock = offset.clone();
    let authority = Authority::local(Limits::default(), move || {
        Timestamp::now()
            .checked_add(Duration::from_secs(clock.load(Ordering::SeqCst)))
            .unwrap()
    });
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        secret()?,
        Arc::new(StaticDirectory::new(Vec::new())?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone());
    let edge = launch(listener, proxy)?;
    let mut bot = Bot::connect(edge.addr, BotOptions::named("Patient")).await?;
    let placed = |event: &BotEvent| matches!(event, BotEvent::SystemMessage(text) if text.contains("Position 1."));
    bot.wait_for(placed, WAIT).await?;
    let ticket = || -> Result<_> {
        let view = authority.inspect_queues()?;
        Ok(view.tickets.first().ok_or("no ticket")?.ticket)
    };
    let original = ticket()?;
    // The lease is over and the grace period is not.
    offset.store(35, Ordering::SeqCst);
    bot.wait_for(placed, WAIT).await?;
    assert_eq!(ticket()?, original);
    offset.store(1000, Ordering::SeqCst);
    bot.wait_for(placed, WAIT).await?;
    assert_ne!(ticket()?, original);
    bot.disconnect().await?;
    Ok(())
}

#[tokio::test]
async fn priority_reconnect_and_a_failed_dial_preserve_the_same_ticket() -> Result {
    use atoll_control::{admission::Authority, queues::QueuePolicy};
    use atoll_proxy::SwitchError;

    let authority = Authority::standalone();
    authority.configure_queues(QueuePolicy {
        priorities: [("priority".into(), 5)].into(),
        ..Default::default()
    })?;
    let priority = Profile::offline("Priority").id;
    let config = offline();
    let listener = TcpListener::bind(config.listen).await?;
    let target = TcpListener::bind(config.listen).await?;
    let (mut publisher, directory) = DirectoryPublisher::new(Snapshot::new(1, vec![])?);
    let proxy = Proxy::new(
        config,
        secret()?,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(authority.clone())
    .with_routing_context(move |id| atoll_routing::RouteRequest {
        permissions: if priority == id {
            vec!["priority".into()]
        } else {
            Vec::new()
        },
        ..Default::default()
    });
    let edge = launch(listener, proxy)?;
    let mut regular = Bot::connect(edge.addr, BotOptions::named("Regular")).await?;
    let fast = Bot::connect(edge.addr, BotOptions::named("Priority")).await?;
    let demoted = |event: &BotEvent| matches!(event, BotEvent::SystemMessage(text) if text.contains("Position 2."));
    regular.wait_for(demoted, WAIT).await?;
    let original = authority.inspect_queues()?.tickets[1].ticket;
    fast.disconnect().await?;
    regular
        .wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Position 1.")),
            WAIT,
        )
        .await?;
    assert_eq!(authority.inspect_queues()?.retained, 1);
    let fast = Bot::connect(edge.addr, BotOptions::named("Priority")).await?;
    regular.wait_for(demoted, WAIT).await?;
    publisher.replace(Snapshot::new(
        2,
        vec![Backend::ready("lobby", 1, target.local_addr()?, 2)],
    )?)?;
    assert_eq!(
        edge.switches.switch(regular.uuid(), "lobby").await,
        Err(SwitchError::Full)
    );
    let (broken, _) = timeout(Duration::from_secs(10), target.accept()).await??;
    assert_eq!(authority.inspect_queues()?.connecting, 1);
    assert_eq!(authority.inspect()?.held, 1);
    drop(broken);
    timeout(WAIT, async {
        while authority.inspect()?.held != 0 {
            sleep(Duration::from_millis(10)).await;
        }
        Result::<_>::Ok(())
    })
    .await??;
    let after = authority.inspect_queues()?;
    assert_eq!(after.queued, 2);
    assert_eq!(after.tickets[1].ticket, original);
    fast.disconnect().await?;
    regular.disconnect().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_match_confirms_in_its_own_world_and_fences_old_reset_counters() -> Result {
    use atoll_pumpkin::{Distro, ManagedArrival, MatchTemplate};
    use atoll_types::{PlayerId, Timestamp};
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let mut config = Distro::Arena.settings();
    config.data_dir = dir.path().join("arena");
    config.forwarding = forwarded_config(dir.path(), &key, Ipv4Addr::LOCALHOST.into())?.forwarding;
    config.online_mode = false;
    config.april_fools = false;
    config.port = 0;
    config.view_distance = 2;
    config.simulation_distance = 2;
    let (loaded, mut confirmations) = tokio::sync::mpsc::channel(2);
    // Control verifies the offer elsewhere. Here the proxy, forwarded Java
    // login, world placement, load acknowledgement and reset are all real.
    let slot = Arc::new(AtomicU32::new(0));
    let selected = slot.clone();
    let resets = Arc::new(AtomicU64::new(0));
    let offered_resets = resets.clone();
    let (observed, mut offers) = tokio::sync::mpsc::channel(3);
    let gate: Arc<atoll_pumpkin::AdmissionGate> = Arc::new(move |_, _| {
        let loaded = loaded.clone();
        let id = atoll_pumpkin::MatchId(selected.load(Ordering::Acquire));
        let counter = offered_resets.load(Ordering::Acquire);
        let observed = observed.clone();
        Box::pin(async move {
            observed
                .try_send((id, counter))
                .map_err(std::io::Error::other)?;
            Ok(ManagedArrival {
                slot: Some((id, counter)),
                epoch: atoll_types::players::SessionEpoch::generate(),
                player: PlayerId(Profile::offline("Entrant").id),
                spectator: false,
                expires_at: Timestamp::now().checked_add(WAIT).unwrap(),
                confirm: Box::pin(
                    async move { loaded.try_send(()).map_err(std::io::Error::other) },
                ),
            })
        })
    });
    let server = Engine::start_managed(config, gate).await?;
    let template = MatchTemplate {
        map: "empty".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let other = server.create_match(template.clone()).await?.id;
    let target = server.create_match(template).await?.id;
    slot.store(target.0, Ordering::Release);
    let edge = start(server.local_addr(), key, offline(), Arc::default()).await?;
    let first = Bot::connect(edge.addr, BotOptions::named("Entrant")).await?;
    assert_eq!(timeout(WAIT, offers.recv()).await?, Some((target, 0)));
    assert_eq!(timeout(WAIT, confirmations.recv()).await?, Some(()));
    assert_eq!(server.match_info(target)?.players, 1);
    assert_eq!(server.match_info(other)?.players, 0);
    assert!(matches!(
        server.place_player(first.uuid(), other),
        Err(atoll_pumpkin::ArenaError::Managed)
    ));
    assert!(matches!(
        server.unplace_player(first.uuid()),
        Err(atoll_pumpkin::ArenaError::Managed)
    ));
    first.disconnect().await?;
    timeout(WAIT, async {
        while server
            .match_info(target)
            .is_ok_and(|info| info.players > 0 || info.placed > 0)
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let (replacement, _) = server.reset_match(target).await?;
    assert_eq!(replacement.resets, 1);
    // Stale placement closes the backend before its Velocity query. A missing
    // forwarding challenge fails login, even when a waiting room is available.
    let stale = Bot::connect(edge.addr, BotOptions::named("Entrant")).await;
    assert_eq!(timeout(WAIT, offers.recv()).await?, Some((target, 0)));
    assert!(
        matches!(stale, Err(BotError::Disconnected(reason)) if reason == "Backend unavailable")
    );
    assert!(server.online_players().is_empty());
    assert_eq!(server.match_info(target)?.placed, 0);
    assert!(confirmations.try_recv().is_err());

    // A current offer for the very same player and slot still enters the
    // replacement world. A blanket rejection cannot satisfy this regression.
    resets.store(replacement.resets, Ordering::Release);
    let current = Bot::connect(edge.addr, BotOptions::named("Entrant")).await?;
    assert_eq!(
        timeout(WAIT, offers.recv()).await?,
        Some((target, replacement.resets))
    );
    assert_eq!(timeout(WAIT, confirmations.recv()).await?, Some(()));
    assert_eq!(server.match_info(target)?.players, 1);
    assert_eq!(server.match_info(other)?.players, 0);
    current.disconnect().await?;
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    Ok(())
}

// A development server is a creative sandbox. A match on it is not, and a
// spectator seat stays one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_arrivals_on_a_dev_server_get_the_mode_of_their_seat() -> Result {
    use atoll_moderation::observe::GameMode;
    use atoll_pumpkin::{
        ArenaConfig, Distro, ManagedArrival, MatchId, MatchTemplate, MissingChunkPolicy,
        StorageMode,
    };
    use atoll_types::{InstanceId, PlayerId, Timestamp};
    use std::sync::Mutex;

    type Seat = (Option<(MatchId, u64)>, bool);

    let dir = tempfile::tempdir()?;
    let key = secret()?;
    let mut config = Distro::Dev.settings();
    config.data_dir = dir.path().join("dev");
    config.forwarding = forwarded_config(dir.path(), &key, Ipv4Addr::LOCALHOST.into())?.forwarding;
    config.online_mode = false;
    config.april_fools = false;
    config.port = 0;
    config.view_distance = 2;
    config.simulation_distance = 2;
    // What the server derives for a disposable template with match slots.
    config.arena = Some(ArenaConfig::default());
    config.storage.mode = StorageMode::ReadOnly;
    config.storage.missing_chunks = MissingChunkPolicy::Empty;
    config.workers.generation = 0;
    config.capabilities.chunk_saving = false;
    config.player_data = false;

    let (loaded, mut confirmations) = tokio::sync::mpsc::channel(1);
    let offer = Arc::new(Mutex::<Seat>::new((None, false)));
    let offered = offer.clone();
    let gate: Arc<atoll_pumpkin::AdmissionGate> = Arc::new(move |_, _| {
        let loaded = loaded.clone();
        let (slot, spectator) = *offered.lock().unwrap();
        Box::pin(async move {
            Ok(ManagedArrival {
                slot,
                epoch: atoll_types::players::SessionEpoch::generate(),
                player: PlayerId(Profile::offline("Entrant").id),
                spectator,
                expires_at: Timestamp::now().checked_add(WAIT).unwrap(),
                confirm: Box::pin(
                    async move { loaded.try_send(()).map_err(std::io::Error::other) },
                ),
            })
        })
    });
    let server = Engine::start_managed(config, gate).await?;
    let mut slots = Vec::new();
    for _ in 0..2 {
        let template = MatchTemplate {
            map: "empty".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        };
        slots.push(server.create_match(template).await?.id);
    }
    let edge = start(server.local_addr(), key, offline(), Arc::default()).await?;
    let [first, second] = [slots[0], slots[1]].map(|id| Some((id, 0)));
    for (slot, spectator, wanted) in [
        (first, false, GameMode::Survival),
        // The same match again, then the next one.
        (first, false, GameMode::Survival),
        (second, false, GameMode::Survival),
        (second, true, GameMode::Spectator),
        (None, false, GameMode::Creative),
    ] {
        *offer.lock().unwrap() = (slot, spectator);
        let bot = Bot::connect(edge.addr, BotOptions::named("Entrant")).await?;
        assert_eq!(timeout(WAIT, confirmations.recv()).await?, Some(()));
        let (player, instance) = (bot.uuid(), InstanceId::generate());
        let (_, seen) = server
            .commands()
            .try_enqueue(move |ctx| ctx.observer_snapshot(player, instance))?
            .wait()
            .await?;
        let mode = seen.ok_or("the player is missing")?.game_mode;
        assert_eq!(mode, wanted, "slot {slot:?}, spectator {spectator}");
        bot.disconnect().await?;
        // The seat ends with the connection. The next login needs a free one.
        timeout(WAIT, async {
            while !server.online_players().is_empty()
                || server
                    .matches()
                    .is_ok_and(|all| all.iter().any(|m| m.placed > 0))
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
    }
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    Ok(())
}
