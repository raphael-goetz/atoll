//! Exercise storage policy through the Java listener with an actual saved map and player.

use std::{
    collections::BTreeMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use atoll_pumpkin::{
    Engine, EngineConfig, EngineError, MissingChunkPolicy, RunningEngine, SaveOutcome,
    StorageConfig, StorageMode, WorldKind,
};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use tokio::time::{sleep, timeout};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
type Tree = BTreeMap<PathBuf, Option<blake3::Hash>>;
const WAIT: Duration = Duration::from_secs(10);

fn hash_tree(root: &Path) -> io::Result<Tree> {
    let mut tree = Tree::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let path = dir.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path.clone());
                tree.insert(path, None);
            } else if kind.is_file() {
                tree.insert(path, Some(blake3::hash(&fs::read(entry.path())?)));
            } else {
                return Err(io::Error::other("unexpected file type in snapshot"));
            }
        }
    }
    Ok(tree)
}

fn config(data_dir: PathBuf) -> EngineConfig {
    EngineConfig {
        data_dir,
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Default::default()
    }
}

async fn join(server: &RunningEngine) -> Result<Bot> {
    let mut bot = Bot::connect(server.local_addr(), BotOptions::named("Builder")).await?;
    bot.wait_for(|e| matches!(e, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    Ok(bot)
}

// Use real command feedback to distinguish a changed block from an ignored packet.
// The published flat map has dirt at Y=-62. "keep" only succeeds for air.
// "destroy" invokes the world's block break path.
async fn set_block(bot: &mut Bot, input: &str, should_change: bool) -> Result {
    bot.command(&format!("setblock ~ -62 ~ {input}")).await?;
    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text)
                if text.starts_with("Changed the block at") || text.contains("Could not set the block")),
            WAIT,
        )
        .await?;
    assert_eq!(
        matches!(event, BotEvent::SystemMessage(text) if text.starts_with("Changed the block at")),
        should_change
    );
    Ok(())
}

async fn published_world(root: &Path, mode: StorageMode) -> Result<(EngineConfig, PathBuf, Tree)> {
    let seed = root.join("publisher");
    let server = Engine::start(config(seed.clone())).await?;
    let bot = join(&server).await?;
    let uuid = bot.uuid();
    timeout(WAIT, server.shutdown()).await??;

    let source = seed.join("world");
    let before = hash_tree(&source)?;
    assert!(before.contains_key(&PathBuf::from(format!("players/data/{uuid}.dat"))));
    assert!(
        before
            .keys()
            .any(|path| path.parent().is_some_and(|p| p.ends_with("region")))
    );

    let instance = root.join("instance");
    fs::create_dir_all(instance.join("data"))?;
    fs::write(
        instance.join("data/ops.json"),
        format!(r#"[{{"uuid":"{uuid}","name":"Builder","level":4}}]"#),
    )?;
    let mut options = config(instance);
    options.storage = StorageConfig {
        mode,
        source: Some(source.clone()),
        // A missing base read must not silently regenerate the same flat terrain.
        missing_chunks: MissingChunkPolicy::Empty,
        ..Default::default()
    };
    Ok((options, source, before))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_keeps_published_bytes_through_play_unload_and_drain() -> Result {
    let root = tempfile::tempdir()?;
    let (options, source, before) = published_world(root.path(), StorageMode::ReadOnly).await?;
    let server = Engine::start(options).await?;
    assert_eq!(hash_tree(&source)?, before);

    let mut bot = join(&server).await?;
    set_block(&mut bot, "minecraft:stone keep", false).await?;
    set_block(&mut bot, "minecraft:air destroy", true).await?;
    set_block(&mut bot, "minecraft:stone keep", true).await?;
    assert_eq!(hash_tree(&source)?, before);
    // The operator command can invoke Pumpkin's save path independently of
    // the host's checkpoint API. Neither path may reach the source.
    bot.command("save-all flush").await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::SystemMessage(text) if text == "Saved the game"),
        WAIT,
    )
    .await?;
    assert_eq!(hash_tree(&source)?, before);
    assert!(matches!(server.checkpoint().await?, SaveOutcome::Discarded));
    assert_eq!(hash_tree(&source)?, before);

    assert!(server.metrics().loaded_chunks > 0);
    bot.disconnect().await?;
    timeout(WAIT, async {
        while !server.online_players().is_empty() || server.metrics().loaded_chunks > 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(hash_tree(&source)?, before);

    let mut resident = join(&server).await?;
    // A spectator still holds a connection and must be included in the drain
    // grace period even though the participant counter has reached zero.
    resident.command("gamemode spectator").await?;
    timeout(WAIT, async {
        loop {
            let sample = server.sample_runtime_metrics().await?;
            if (sample.players, sample.participants) == (1, 0) {
                return Ok::<(), EngineError>(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    let address = server.local_addr();
    let queue = server.commands();
    let drain = server.drain(Duration::from_secs(2));
    tokio::pin!(drain);
    // Poll drain first, then cross a tick boundary before the late login.
    tokio::select! {
        biased;
        outcome = &mut drain => return Err(format!("drain skipped its grace period: {outcome:?}").into()),
        result = async {
            queue.try_enqueue(|_| ())?.wait().await?;
            assert!(matches!(
                Bot::connect(address, BotOptions::named("Late")).await,
                Err(BotError::Disconnected(_))
            ));
            Ok::<_, Box<dyn Error>>(())
        } => result?,
    }
    assert!(matches!(
        timeout(WAIT, drain).await??,
        SaveOutcome::Discarded
    ));
    resident
        .wait_for(|e| matches!(e, BotEvent::Disconnect { .. }), WAIT)
        .await?;
    assert_eq!(hash_tree(&source)?, before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlay_survives_reopen_and_discard_restores_the_published_block() -> Result {
    let root = tempfile::tempdir()?;
    let (options, source, before) = published_world(root.path(), StorageMode::CopyOnWrite).await?;
    let overlay = options.data_dir.join("world");
    let server = Engine::start(options.clone()).await?;
    assert_eq!(hash_tree(&source)?, before);
    let mut bot = join(&server).await?;
    set_block(&mut bot, "minecraft:gold_block keep", false).await?;
    set_block(&mut bot, "minecraft:air destroy", true).await?;
    assert_eq!(hash_tree(&source)?, before);
    assert!(matches!(
        server.checkpoint().await?,
        SaveOutcome::Saved { .. }
    ));
    assert_eq!(hash_tree(&source)?, before);
    assert!(
        overlay
            .join(format!("players/data/{}.dat", bot.uuid()))
            .is_file()
    );
    assert!(matches!(
        timeout(WAIT, server.drain(Duration::ZERO)).await??,
        SaveOutcome::Saved { .. }
    ));
    assert_eq!(hash_tree(&source)?, before);

    let server = Engine::start(options.clone()).await?;
    let mut bot = join(&server).await?;
    set_block(&mut bot, "minecraft:gold_block keep", true).await?;
    timeout(WAIT, server.shutdown()).await??;
    assert_eq!(hash_tree(&source)?, before);

    fs::remove_dir_all(overlay)?;
    let server = Engine::start(options).await?;
    let mut bot = join(&server).await?;
    set_block(&mut bot, "minecraft:gold_block keep", false).await?;
    timeout(WAIT, server.shutdown()).await??;
    assert_eq!(hash_tree(&source)?, before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_player_write_fails_both_the_checkpoint_and_final_drain() -> Result {
    let root = tempfile::tempdir()?;
    let server = Engine::start(config(root.path().to_owned())).await?;
    let bot = join(&server).await?;
    let SaveOutcome::Saved { digest, .. } = server.checkpoint().await? else {
        return Err("writable checkpoint discarded player data".into());
    };
    let world = root.path().join("world");
    let current = world.join(".atoll/CURRENT");
    let complete = fs::read(&current)?;
    let snapshot = world.join(".atoll/checkpoints").join(digest);
    let durable_files = hash_tree(&snapshot)?;
    let player = PathBuf::from(format!("players/data/{}.dat", bot.uuid()));
    assert!(durable_files.contains_key(&player));
    // Block just the player write with a directory at its file path. This works
    // even on test runners with permission to bypass read-only mode bits.
    let path = world.join(player);
    fs::rename(&path, root.path().join("previous-player.dat"))?;
    fs::create_dir(path)?;
    assert!(matches!(
        timeout(WAIT, server.checkpoint()).await?,
        Err(EngineError::Checkpoint(detail)) if detail.contains("player")
    ));
    assert_eq!(fs::read(&current)?, complete);
    assert!(matches!(
        timeout(WAIT, server.drain(Duration::ZERO)).await?,
        Err(EngineError::Shutdown(_))
    ));
    assert_eq!(fs::read(&current)?, complete);
    assert_eq!(hash_tree(&snapshot)?, durable_files);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_spawn_supplies_void_terrain_or_disconnects_without_waiting_for_generation()
-> Result {
    for policy in [MissingChunkPolicy::Empty, MissingChunkPolicy::Reject] {
        let root = tempfile::tempdir()?;
        let mut options = config(root.path().to_owned());
        options.storage.missing_chunks = policy;
        let server = timeout(WAIT, Engine::start(options)).await??;
        assert!(matches!(
            timeout(WAIT, server.load_chunk(20, 20, true)).await?,
            Err(EngineError::GenerationDisabled)
        ));
        if policy == MissingChunkPolicy::Empty {
            timeout(WAIT, server.load_chunk(20, 20, false)).await??;
            let bot = join(&server).await?;
            // A flat generator would put the player just above the bedrock and dirt.
            assert!(bot.position()[1] > 0.0);
            bot.disconnect().await?;
        } else {
            assert!(matches!(
                timeout(WAIT, server.load_chunk(20, 20, false)).await?,
                Err(EngineError::ChunkUnavailable)
            ));
            assert!(matches!(
                Bot::connect(server.local_addr(), BotOptions::named("Visitor")).await,
                Err(BotError::Disconnected(reason)) if reason.contains("destination chunk")
            ));
            assert_eq!(server.metrics().loaded_chunks, 0);
        }
        timeout(WAIT, server.shutdown()).await??;
    }
    Ok(())
}
