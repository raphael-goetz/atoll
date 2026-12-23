//! What a joining player gets in a lobby without a map: a small platform under
//! the spawn, and a way back for those who step off it.

use std::{collections::BTreeMap, time::Duration};

use atoll_pumpkin::{Distro, Engine, EngineConfig, RunningEngine, block_name};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_wire::{blocks::ChunkColumn, player::PlayerPacket};
use tokio::time::{Instant, sleep, timeout_at};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(15);
const TICK: Duration = Duration::from_millis(50);
const SPAWN: [f64; 3] = [0.5, 64.0, 0.5];

async fn lobby(directory: &std::path::Path) -> Result<RunningEngine> {
    Ok(Engine::start(EngineConfig {
        data_dir: directory.join("lobby"),
        port: 0,
        online_mode: false,
        ..Distro::Lobby.settings()
    })
    .await?)
}

/// Every block in the 49 chunks that a joining player receives.
async fn received(bot: &mut Bot) -> Result<Vec<[i32; 3]>> {
    let mut columns = BTreeMap::new();
    while columns.len() < 49 {
        let event = bot
            .wait_for(|event| matches!(event, BotEvent::Chunk { .. }), WAIT)
            .await?;
        if let BotEvent::Chunk { position, packet } = event {
            columns.insert(position, ChunkColumn::decode(&packet[1..])?);
        }
    }
    let mut blocks = Vec::new();
    for ([chunk_x, chunk_z], column) in &columns {
        for (x, z) in (0..256).map(|cell| (cell % 16, cell / 16)) {
            for y in -64..320 {
                let state = column.get(x, y, z, -64).ok_or("outside the chunk")?;
                if state != 0 {
                    assert_eq!(block_name(state), Some("stone"));
                    blocks.push([chunk_x * 16 + x as i32, y, chunk_z * 16 + z as i32]);
                }
            }
        }
    }
    blocks.sort_unstable();
    Ok(blocks)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lobby_without_a_map_sends_a_platform_to_every_player() -> Result {
    let directory = tempfile::tempdir()?;
    let engine = lobby(directory.path()).await?;
    let platform: Vec<_> = (-4..=4)
        .flat_map(|x| (-4..=4).map(move |z| [x, 63, z]))
        .collect();
    let mut bots = Vec::new();
    for name in ["First", "Second"] {
        let options = BotOptions {
            observe_chunks: true,
            ..BotOptions::named(name)
        };
        let mut bot = Bot::connect(engine.local_addr(), options).await?;
        assert_eq!(bot.position(), SPAWN);
        assert_eq!(received(&mut bot).await?, platform, "{name}");
        bots.push(bot);
    }
    for bot in bots {
        bot.disconnect().await?;
    }
    engine.shutdown().await?;
    Ok(())
}

/// Fall at a speed that a client reports, down to `target`.
async fn fall_to(bot: &Bot, target: f64) -> Result {
    while bot.position()[1] > target {
        let left = bot.position()[1] - target;
        bot.fall_by(left.min(3.0)).await?;
        sleep(TICK).await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_who_falls_off_the_platform_is_back_within_a_second() -> Result {
    let directory = tempfile::tempdir()?;
    let engine = lobby(directory.path()).await?;
    let mut watcher = Bot::connect(engine.local_addr(), BotOptions::named("Watcher")).await?;
    let mut bot = Bot::connect(engine.local_addr(), BotOptions::default()).await?;
    let faller = bot.uuid();
    let height = || {
        let players = engine.online_players();
        players.iter().find(|p| p.uuid == faller).map(|p| p.y)
    };
    bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    // Until the join is complete the server ignores movement.
    let deadline = Instant::now() + WAIT;
    while engine.online_players().iter().all(|p| p.x < 5.0) {
        assert!(Instant::now() < deadline, "the server ignores the bot");
        bot.move_to(5.5, 64.0, 0.5).await?;
        sleep(TICK).await;
    }
    bot.look(90.0, 45.0).await?;
    while bot.events().try_recv().is_ok() {}

    // At the limit nothing happens.
    fall_to(&bot, 32.0).await?;
    let quiet = Instant::now() + Duration::from_millis(500);
    while let Ok(event) = timeout_at(quiet, bot.events().recv()).await {
        let event = event?;
        assert!(!matches!(event, BotEvent::PositionSync { .. }), "{event:?}");
    }
    assert_eq!(height(), Some(32.0));
    let moved = |wanted: [f64; 3]| {
        move |event: &BotEvent| {
            matches!(event, BotEvent::EntityMoved { uuid, position, .. }
                if *uuid == faller && *position == wanted)
        }
    };
    watcher.wait_for(moved([5.5, 32.0, 0.5]), WAIT).await?;

    bot.fall_by(1.0).await?;
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match timeout_at(deadline, bot.events().recv()).await?? {
            BotEvent::PositionSync {
                position,
                yaw,
                pitch,
            } => {
                assert_eq!((position, yaw, pitch), (SPAWN, 0.0, 0.0));
                break;
            }
            BotEvent::Player(packet) => {
                assert!(!matches!(
                    packet,
                    PlayerPacket::Health { .. } | PlayerPacket::Death(_)
                ));
            }
            BotEvent::Disconnect { reason } => return Err(reason.into()),
            _ => {}
        }
    }
    assert_eq!(height(), Some(64.0));
    // Others see the player at the spawn too, and walking on from there.
    watcher.wait_for(moved(SPAWN), WAIT).await?;
    bot.move_to(1.5, 64.0, 0.5).await?;
    watcher.wait_for(moved([1.5, 64.0, 0.5]), WAIT).await?;
    bot.disconnect().await?;
    watcher.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
