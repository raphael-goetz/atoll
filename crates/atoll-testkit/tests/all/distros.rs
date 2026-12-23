//! An acknowledgement identifies the first simulation tick with the new radius.

use std::{error::Error, time::Duration};

use atoll_pumpkin::{Distro, Engine, EngineConfig, RestartReason, StorageMode};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_radius_changes_stationary_players_and_declines_mixed_revisions()
-> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let mut desired = EngineConfig {
        data_dir: directory.path().into(),
        port: 0,
        online_mode: false,
        ..Distro::Lobby.settings()
    };
    let engine = Engine::start(desired.clone()).await?;
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::default()).await?;
    let wait = Duration::from_secs(10);
    bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), wait)
        .await?;
    let boundary = || async { engine.commands().try_enqueue(|_| ())?.wait().await };
    // Login and chunk delivery run independently of the ticker. Cross a full
    // simulation tick after login before sampling the player's initial area.
    timeout(wait, boundary()).await??;
    timeout(wait, boundary()).await??;
    assert_eq!(engine.active_chunks(), 49);
    for (revision, radius) in [(2, 1_u8), (3, 4)] {
        desired.revision = revision.try_into()?;
        desired.simulation_distance = radius;
        let before = engine.metrics().tick_count;
        let applied = timeout(wait, engine.apply_settings(desired.clone())).await??;
        assert!(applied.applied_tick > before);
        assert!(applied.restart_required.is_empty());
        assert_eq!(applied.revision, desired.revision);
        assert_eq!(applied.simulation_distance, radius);
        // Receipts acknowledge the pre-tick command. Observe after simulation.
        let (next, ()) = timeout(wait, boundary()).await??;
        assert!(next > applied.applied_tick);
        assert_eq!(engine.active_chunks(), (2 * usize::from(radius) + 1).pow(2));
    }
    let previous = engine.effective_settings();
    assert!(engine.apply_settings(desired.clone()).await.is_err());
    desired.revision = 4.try_into()?;
    desired.simulation_distance = 0;
    assert!(engine.apply_settings(desired.clone()).await.is_err());
    desired.simulation_distance = 2;
    desired.port = 1;
    desired.storage.mode = StorageMode::Writable;
    desired.registry_version += 1;
    desired.capabilities.commands = true;
    let refused = engine.apply_settings(desired).await?;
    assert_eq!(
        refused.restart_required,
        [
            RestartReason::Listener,
            RestartReason::Storage,
            RestartReason::Registry,
            RestartReason::Features,
        ]
    );
    assert_eq!(refused.revision, previous.revision);
    assert_eq!(engine.effective_settings(), previous);
    timeout(wait, boundary()).await??;
    assert_eq!(engine.active_chunks(), 81);
    bot.disconnect().await?;
    timeout(wait, engine.shutdown()).await??;
    Ok(())
}

// Tests that expect no mob rely on this event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_reports_a_mob_that_enters_its_view() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: directory.path().into(),
        port: 0,
        online_mode: false,
        ..Distro::Dev.settings()
    })
    .await?;
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::default()).await?;
    let wait = Duration::from_secs(20);
    bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), wait)
        .await?;
    let [x, y, z] = bot.position();
    let summon = format!("summon minecraft:slime {} {y} {z}", x + 2.0);
    engine.run_console_command(&summon).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::OtherSpawned { kind: "slime", .. }),
        wait,
    )
    .await?;
    bot.disconnect().await?;
    timeout(wait, engine.shutdown()).await??;
    Ok(())
}
