//! Loopback Java sessions crossing a real proxy and the embedded server.

use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, OnceLock},
    time::Duration,
};

use atoll_observe::Registry;
use atoll_proxy::{
    Admission, AdmissionPolicy, AuthError, Backend, DirectoryPublisher, Profile, Property, Proxy,
    ProxyConfig, SessionVerifier, Snapshot, StaticDirectory, Verification,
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
    let secret_file = dir.path().join("forwarding.key");
    std::fs::write(&secret_file, format!("{key}\n"))?;
    let server = Engine::start(EngineConfig {
        data_dir: dir.path().join("server"),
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
    .await?;
    let result = timeout(Duration::from_secs(20), test(&server, key)).await;
    timeout(Duration::from_secs(10), server.shutdown()).await??;
    result?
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
    let listener = tokio::spawn(proxy.serve(listener)).abort_handle();
    Ok(Edge {
        addr,
        listener,
        metrics,
    })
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
