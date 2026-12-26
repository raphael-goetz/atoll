//! A map boundary exists on one Java connection and never in the save.

use std::time::Duration;

use anyhow::Result;
use atoll_pumpkin::{DebugRegion, Distro, Engine, EngineConfig, RunningEngine};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::PlayerId;
use atoll_wire::hud::HudPacket;

const WAIT: Duration = Duration::from_secs(30);
const MARKER: &str = "end of overlay check";

async fn join(engine: &RunningEngine, name: &str) -> Result<Bot> {
    let options = BotOptions {
        connect_timeout: WAIT,
        ..BotOptions::named(name)
    };
    Ok(Bot::connect_embedded(engine, options).await?)
}

// A later packet on this same stream is the barrier. No negative assertion
// depends on how quickly the network or ticker delivers its next frame.
async fn no_overlay(engine: &RunningEngine, bot: &mut Bot) -> Result<()> {
    engine
        .commands()
        .try_enqueue(|ctx| ctx.broadcast(MARKER))?
        .wait()
        .await?;
    bot.wait_for(
        |event| {
            assert!(!matches!(event, BotEvent::OtherSpawned { kind: "block_display", .. }));
            assert!(!matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text.starts_with("DEV ")));
            matches!(event, BotEvent::SystemMessage(text) if text == MARKER)
        },
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outlines_are_private_and_stop_on_toggle_or_reconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        ..Distro::Dev.settings()
    })
    .await?;
    let mut viewer = join(&engine, "Viewer").await?;
    let mut other = join(&engine, "Bystander").await?;
    let id = PlayerId(viewer.uuid());
    let min = viewer.position().map(|value| value.floor() as i32);
    let regions = [DebugRegion::Cuboid {
        dimension: "minecraft:overworld",
        min,
        max: min.map(|v| v + 1),
    }];
    assert!(engine.toggle_debug(id, true));
    engine.render_debug(|_| "DEV boundary".into(), &regions);
    let mut shown = Vec::new();
    viewer
        .wait_for(
            |event| {
                if let BotEvent::OtherSpawned {
                    entity_id,
                    kind: "block_display",
                } = event
                {
                    shown.push(*entity_id);
                }
                matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text == "DEV boundary")
            },
            WAIT,
        )
        .await?;
    assert_eq!(shown.len(), 12);
    no_overlay(&engine, &mut other).await?;
    assert!(engine.toggle_debug(id, false));
    viewer
        .wait_for(
            |event| matches!(event, BotEvent::EntitiesRemoved(ids) if *ids == shown),
            WAIT,
        )
        .await?;
    viewer
        .wait_for(
            |event| matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text.is_empty()),
            WAIT,
        )
        .await?;
    assert!(!engine.debug_active());

    assert!(engine.toggle_debug(id, true));
    viewer.disconnect().await?;
    tokio::time::timeout(WAIT, async {
        while engine.online_players().iter().any(|p| p.uuid == id.0) {
            engine.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok::<_, atoll_pumpkin::CommandError>(())
    })
    .await??;
    let mut back = join(&engine, "Viewer").await?;
    assert_eq!(PlayerId(back.uuid()), id);
    engine.render_debug(|_| "DEV boundary".into(), &regions);
    assert!(!engine.debug_active());
    no_overlay(&engine, &mut back).await?;
    back.disconnect().await?;
    other.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
