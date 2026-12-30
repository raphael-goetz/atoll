//! Exercise the real TCP signalling listener, UDP transport and Java socket together.

use std::{net::SocketAddr, time::Duration};

use anyhow::{Context, Result, ensure};
use atoll_pumpkin::{Engine, EngineConfig, RunningEngine, WorldKind};
use atoll_testkit::{Bot, BotEvent, BotOptions, TestPlayer, bedrock};
use tokio::time::timeout;

mod screens;
mod things;
mod world;

const WAIT: Duration = Duration::from_secs(30);
// Each world owns worker pools. Avoid starting the entire suite's worlds at once.
static WORLDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

async fn scenario(test: impl AsyncFnOnce(&RunningEngine, SocketAddr) -> Result<()>) -> Result<()> {
    scenario_with(
        EngineConfig {
            world: WorldKind::Flat,
            ..Default::default()
        },
        test,
    )
    .await
}

async fn scenario_with(
    config: EngineConfig,
    test: impl AsyncFnOnce(&RunningEngine, SocketAddr) -> Result<()>,
) -> Result<()> {
    let _permit = WORLDS.acquire().await?;
    let dir = tempfile::tempdir()?;
    let (server, address) = Engine::start_bedrock_test(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 4,
        simulation_distance: 2,
        ..config
    })
    .await?;
    let result = timeout(Duration::from_secs(120), test(&server, address)).await;
    timeout(WAIT, server.shutdown())
        .await
        .context("shutdown")??;
    result.context("mixed scenario")?
}

async fn walk(player: &mut impl TestPlayer, server: &RunningEngine) -> Result<()> {
    let [x, y, z] = player.position();
    player.look(90., 0.).await?;
    player.move_to(x - 1., y, z).await?;
    timeout(WAIT, async {
        while !server.online_players().iter().any(|p| {
            p.uuid == player.uuid()
                && (p.x - (x - 1.)).abs() < 0.01
                && (p.y - y).abs() < 0.01
                && (p.z - z).abs() < 0.01
        }) {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("server did not observe the walk")??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_join_chat_and_walk() -> Result<()> {
    scenario(join_chat_walk).await
}

async fn join_chat_walk(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let mut java = Bot::connect(
        server.local_addr(),
        BotOptions {
            connect_timeout: WAIT,
            observe_chunks: true,
            ..BotOptions::named("Walker")
        },
    )
    .await
    .context("Java login")?;
    let mut bed = bedrock::Bot::connect(address, bedrock::BotOptions::named("Swimmer"))
        .await
        .context("Bedrock login")?;
    ensure!(
        server
            .online_players()
            .iter()
            .any(|p| p.uuid == bed.uuid() && p.name == "Swimmer")
    );
    bed.wait_until(|s| s.health == 20., WAIT)
        .await
        .context("Bedrock health")?;
    let [x, y, z] = bed.position().map(|n| n.floor() as i32);
    bed.wait_until(|s| s.terrain.block([x, y - 1, z]).is_some(), WAIT)
        .await
        .context("Bedrock spawn column")?;
    let id = java.entity_id();
    let feet = java.position();
    bed.wait_until(
        |s| {
            s.entities
                .get(&id)
                .is_some_and(|p| world::near(p.position, feet))
        },
        WAIT,
    )
    .await
    .context("Bedrock sees the Java player's feet before the first move")?;
    bed.chat("hello from the water").await?;
    both_read(&mut java, &mut bed, "hello from the water").await?;
    java.chat("hello from the shore").await?;
    both_read(&mut java, &mut bed, "hello from the shore").await?;
    bed.command("me waves from the water").await?;
    both_read(&mut java, &mut bed, "waves from the water").await?;
    let record = server.chat_as(java.uuid(), "hello from the game")?;
    ensure!(record.delivered == 2, "mixed chat delivery {record:?}");
    both_read(&mut java, &mut bed, "hello from the game").await?;
    walk(&mut java, server).await.context("Java walk")?;
    walk(&mut bed, server).await.context("Bedrock walk")?;
    let leaving = bed.uuid();
    bed.disconnect().await?;
    wait_for_departure(server, leaving).await?;
    java.disconnect().await?;
    Ok(())
}

async fn wait_for_departure(server: &RunningEngine, leaving: uuid::Uuid) -> Result<()> {
    timeout(WAIT, async {
        while server.online_players().iter().any(|p| p.uuid == leaving) {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("Bedrock disconnect did not release the player")?
}

async fn both_read(java: &mut Bot, bed: &mut bedrock::Bot, body: &str) -> Result<()> {
    let event = java
        .wait_for(
            |e| matches!(e, BotEvent::Chat { text, .. } if text.contains(body)),
            WAIT,
        )
        .await
        .with_context(|| format!("Java chat receipt for {body}"))?;
    let BotEvent::Chat { text, .. } = event else {
        unreachable!()
    };
    bed.wait_for(
        |e| matches!(e, bedrock::Event::Chat { text: line } if line == &text),
        WAIT,
    )
    .await
    .with_context(|| format!("Bedrock chat receipt for {body}"))?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_version_rejection_leaves_the_listener_available() -> Result<()> {
    scenario(async |_, address| {
        let old = bedrock::Bot::connect(
            address,
            bedrock::BotOptions {
                protocol: bedrock::PROTOCOL_VERSION - 1,
                ..Default::default()
            },
        )
        .await;
        ensure!(
            matches!(old, Err(bedrock::Error::Status(1))),
            "unexpected version result {:?}",
            old.err()
        );
        let next = bedrock::Bot::connect(address, bedrock::BotOptions::default()).await?;
        next.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn bedrock_fixture_requires_an_offline_loopback_world() {
    for config in [
        EngineConfig::default(),
        EngineConfig {
            online_mode: false,
            bind_address: std::net::Ipv4Addr::UNSPECIFIED.into(),
            ..Default::default()
        },
    ] {
        assert!(matches!(
            Engine::start_bedrock_test(config).await,
            Err(atoll_pumpkin::EngineError::InvalidConfig(_))
        ));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_decode_failure_only_closes_the_affected_player() -> Result<()> {
    scenario(async |server, address| {
        let mut other =
            bedrock::Bot::connect(address, bedrock::BotOptions::named("Walker")).await?;
        let malformed =
            bedrock::Bot::connect(address, bedrock::BotOptions::named("Swimmer")).await?;
        // The hotbar packet requires a slot, a window and a selection flag.
        malformed.send_raw(48, &[]).await?;
        wait_for_departure(server, malformed.uuid()).await?;
        walk(&mut other, server).await?;
        other.disconnect().await?;
        Ok(())
    })
    .await
}
