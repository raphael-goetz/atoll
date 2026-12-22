//! The block edits of the benchmark's builders really change the world.

use std::{error::Error, time::Duration};

use atoll_pumpkin::{Distro, Engine, EngineConfig};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_creative_bot_places_and_breaks_a_block() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    // Spawn protection stops everybody but operators from building near spawn.
    let access = directory.path().join("data");
    std::fs::create_dir_all(&access)?;
    let uuid = uuid::Builder::from_md5_bytes(md5::compute("OfflinePlayer:Builder").0).into_uuid();
    std::fs::write(
        access.join("ops.json"),
        format!(r#"[{{"uuid":"{uuid}","name":"Builder","level":4}}]"#),
    )?;
    let engine = Engine::start(EngineConfig {
        data_dir: directory.path().into(),
        port: 0,
        online_mode: false,
        view_distance: 2,
        simulation_distance: 2,
        ..Distro::Dev.settings()
    })
    .await?;
    let options = BotOptions {
        observe_blocks: true,
        ..BotOptions::named("Builder")
    };
    let mut bot = Bot::connect(engine.local_addr(), options).await?;
    bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    let [x, y, z] = bot.position().map(|axis| axis.floor() as i32);
    let floor = [x + 2, y - 1, z];
    let block = [x + 2, y, z];
    bot.creative_block(36, 64).await?;
    bot.select_hotbar(0).await?;
    bot.use_item_on(floor, 1).await?;
    let placed = |event: &BotEvent, air: bool| {
        matches!(event, BotEvent::BlocksChanged { states, .. }
            if states.iter().any(|(at, state)| *at == block && (*state == 0) == air))
    };
    bot.wait_for(|event| placed(event, false), WAIT).await?;
    bot.break_block(block, 2).await?;
    bot.wait_for(|event| placed(event, true), WAIT).await?;
    bot.disconnect().await?;
    timeout(WAIT, engine.shutdown()).await??;
    Ok(())
}
