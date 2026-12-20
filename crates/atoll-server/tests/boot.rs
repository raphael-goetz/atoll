//! Exercise the real Java listener and embedded shutdown without external services.

use std::{
    env,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    time::Duration,
};

use anyhow::{Context, Result};
use atoll_pumpkin::{Engine, EngineConfig, EngineError, ForwardingConfig, WorldKind};
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn void_server_answers_a_java_ping_then_stops() -> Result<()> {
    let original = env::current_dir()?;
    let data = tempfile::tempdir()?;
    let config = EngineConfig {
        data_dir: data.path().to_owned(),
        bind_address: Ipv4Addr::LOCALHOST.into(),
        port: 0,
        max_players: 12,
        motd: "Atoll • void test".into(),
        online_mode: false,
        world: WorldKind::Void,
        ..EngineConfig::default()
    };

    let reserved = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let conflict = EngineConfig {
        port: reserved.local_addr()?.port(),
        ..config.clone()
    };
    assert!(matches!(
        Engine::start(conflict).await,
        Err(EngineError::Io(error)) if error.kind() == std::io::ErrorKind::AddrInUse
    ));
    assert!(data.path().read_dir()?.next().is_none());
    drop(reserved);

    let engine = Engine::start(config.clone()).await?;
    let address = engine.local_addr();
    assert!(address.ip().is_loopback());
    assert_ne!(address.port(), 0);
    assert!(matches!(
        Engine::start(config.clone()).await,
        Err(EngineError::AlreadyRunning)
    ));
    let response = timeout(Duration::from_secs(5), atoll_wire::ping(address)).await;
    timeout(Duration::from_secs(10), engine.shutdown())
        .await
        .context("shutdown exceeded ten seconds")??;

    let status = response.context("status ping timed out")??;
    assert_eq!(status.protocol, atoll_wire::PROTOCOL_VERSION);
    assert_eq!(status.version, atoll_wire::GAME_VERSION);
    assert_eq!(status.motd, config.motd);
    assert_eq!(status.max_players, config.max_players);
    assert_eq!(env::current_dir()?, original);
    assert_eq!(
        data.path().join("world/level.dat").is_file(),
        config.storage.mode == atoll_pumpkin::StorageMode::Writable
    );
    assert!(data.path().join("data/ops.json").is_file());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarding_fails_closed_before_world_load_or_handshake() -> Result<()> {
    let data = tempfile::tempdir()?;
    let secret_file = data.path().join("forwarding.secret");
    let mut config = EngineConfig {
        data_dir: data.path().join("instance"),
        port: 0,
        forwarding: Some(ForwardingConfig {
            secret_file: secret_file.clone(),
            trusted_proxies: Vec::new(),
        }),
        ..EngineConfig::default()
    };
    assert!(matches!(
        Engine::start(config.clone()).await,
        Err(EngineError::InvalidConfig(_))
    ));
    // The listener and connecting peer use IPv4. Only IPv6 loopback is trusted.
    config.forwarding = Some(ForwardingConfig {
        secret_file: secret_file.clone(),
        trusted_proxies: vec![Ipv6Addr::LOCALHOST.into()],
    });
    assert!(matches!(
        Engine::start(config.clone()).await,
        Err(EngineError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound
    ));
    for bad_key in [
        String::new(),
        "x".repeat(31),
        "x".repeat(4097),
        "x\ny".repeat(20),
    ] {
        std::fs::write(&secret_file, bad_key)?;
        assert!(matches!(
            Engine::start(config.clone()).await,
            Err(EngineError::InvalidConfig(_))
        ));
    }
    std::fs::write(&secret_file, format!("{}\r\n", "x".repeat(32)))?;
    assert!(!config.data_dir.exists());

    let engine = Engine::start(config).await?;
    let socket = tokio::net::TcpStream::connect(engine.local_addr()).await?;
    let result = timeout(Duration::from_secs(3), socket.peek(&mut [0])).await?;
    engine.shutdown().await?;
    assert!(
        matches!(result, Ok(0))
            || result.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset)
    );
    Ok(())
}
