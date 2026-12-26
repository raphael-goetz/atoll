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
async fn unreadable_player_files_refuse_login_and_survive_a_checkpoint() -> Result {
    let root = tempfile::tempdir()?;
    let server = Engine::start(config(root.path().to_owned())).await?;
    let players = root.path().join("world/players");
    for (name, folder, extension, directory) in [
        ("Progress", "advancements", "json", false),
        ("Inventory", "data", "dat", false),
        ("ReadError", "data", "dat", true),
    ] {
        let id = crate::arena::offline_uuid(name);
        let path = players.join(folder).join(format!("{id}.{extension}"));
        // A directory makes reads fail even if the runner can bypass mode bits.
        if directory {
            fs::create_dir(&path)?;
        } else {
            fs::write(&path, b"damaged")?;
        }
        let result = timeout(
            WAIT,
            Bot::connect(server.local_addr(), BotOptions::named(name)),
        )
        .await?;
        let Err(BotError::Disconnected(reason)) = result else {
            return Err(format!("expected a disconnect for {folder}/{extension}").into());
        };
        assert!(
            reason.contains("could not load your saved data"),
            "{reason}"
        );
        assert!(!reason.contains(&id.to_string()));
        assert!(server.online_players().is_empty());
        server.checkpoint().await?;
        if directory {
            fs::remove_dir(&path)?;
        } else {
            assert_eq!(fs::read(&path)?, b"damaged");
        }
    }
    // Progress of another game version is intact. It is set aside, not refused.
    let id = crate::arena::offline_uuid("Upgraded");
    let progress = players.join(format!("advancements/{id}.json"));
    let other = br#"{"DataVersion":1}"#;
    fs::write(&progress, other)?;
    let bot = Bot::connect(server.local_addr(), BotOptions::named("Upgraded")).await?;
    server.checkpoint().await?;
    bot.disconnect().await?;
    assert_eq!(fs::read(&progress)?, other);
    // Missing files still allow a new player to join and save normally.
    let bot = join(&server).await?;
    server.shutdown().await?;
    assert!(players.join(format!("data/{}.dat", bot.uuid())).is_file());
    Ok(())
}

/// A change of server and back is this fast. The last save may still be running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_who_comes_back_at_once_finds_what_they_left_with() -> Result {
    let root = tempfile::tempdir()?;
    let id = crate::arena::offline_uuid("Builder");
    fs::create_dir(root.path().join("data"))?;
    fs::write(
        root.path().join("data/ops.json"),
        format!(r#"[{{"uuid":"{id}","name":"Builder","level":4}}]"#),
    )?;
    let server = Engine::start(config(root.path().to_owned())).await?;
    let mut bot = join(&server).await?;
    for round in 1..=8_u8 {
        let x = f64::from(round) + 0.5;
        bot.command(&format!("tp @s {x} 90 0.5")).await?;
        bot.wait_for(
            |e| matches!(e, BotEvent::PositionSync { position, .. } if position[0] == x),
            WAIT,
        )
        .await?;
        bot.disconnect().await?;
        bot = timeout(WAIT, async {
            loop {
                match Bot::connect(server.local_addr(), BotOptions::named("Builder")).await {
                    // The server has not noticed yet that the old connection is gone.
                    Err(BotError::Disconnected(_)) => sleep(Duration::from_millis(5)).await,
                    back => return back,
                }
            }
        })
        .await??;
        assert_eq!(server.online_players().len(), 1);
        assert_eq!(bot.position()[0], x);
    }
    server.shutdown().await?;
    Ok(())
}

/// A proxy sends a player to another server when it hears that this one stopped. Any
/// other refusal ends the connection.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_login_that_waits_for_the_last_save_hears_that_the_server_stops() -> Result {
    let root = tempfile::tempdir()?;
    let id = crate::arena::offline_uuid("Builder");
    let mut server = Engine::start(config(root.path().to_owned())).await?;
    let bot = join(&server).await?;
    // Opening a pipe for writing waits for a reader, so the last save hangs.
    let new = root.path().join(format!("world/players/data/{id}.dat.new"));
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&new)
            .status()?
            .success()
    );
    bot.disconnect().await?;
    let address = server.local_addr();
    let refused = timeout(WAIT * 2, async {
        loop {
            let mut login = tokio::spawn(Bot::connect(address, BotOptions::named("Builder")));
            // An early answer: the server has not noticed yet that the player left.
            if timeout(Duration::from_secs(1), &mut login).await.is_err() {
                server.request_stop();
                return login.await;
            }
        }
    })
    .await;
    // Let the save go on, also when the login was wrong. It fails and is tried again.
    let released = root.path().join("released");
    fs::rename(&new, &released)?;
    let _reader = fs::File::options().read(true).write(true).open(released)?;
    server.request_stop();
    server.wait().await?;
    let refused = refused??;
    let Err(BotError::Disconnected(reason)) = refused else {
        return Err("the login must be refused".into());
    };
    assert!(reason.contains("Server stopped"), "{reason}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreadable_player_in_base_does_not_create_an_overlay_save() -> Result {
    let root = tempfile::tempdir()?;
    let (options, source, _) = published_world(root.path(), StorageMode::CopyOnWrite).await?;
    let id = crate::arena::offline_uuid("Builder");
    let relative = format!("players/data/{id}.dat");
    let upper = options.data_dir.join("world").join(&relative);
    let lower = source.join(relative);
    fs::write(&lower, b"damaged")?;
    let server = Engine::start(options).await?;
    let login = timeout(
        WAIT,
        Bot::connect(server.local_addr(), BotOptions::named("Builder")),
    )
    .await?;
    server.shutdown().await?;
    assert!(matches!(login, Err(BotError::Disconnected(_))));
    assert!(!upper.try_exists()?);
    assert_eq!(fs::read(lower)?, b"damaged");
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

#[path = "support/lobby_light.rs"]
mod lobby_light;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn lobby_serves_the_same_protected_lit_snapshot_to_two_clients() -> Result {
    use atoll_pumpkin::{Distro, LobbyConfig};

    let root = tempfile::tempdir()?;
    let publisher = Engine::start(config(root.path().join("publisher"))).await?;
    // A view radius of two includes seven rows of seven chunks on this pin.
    for z in -3..=3 {
        for x in -3..=3 {
            publisher.load_chunk(x, z, true).await?;
        }
    }
    let SaveOutcome::Saved { digest, .. } = publisher.drain(Duration::ZERO).await? else {
        return Err("fixture not published".into());
    };
    let source = root
        .path()
        .join("publisher/world/.atoll/checkpoints")
        .join(digest);
    let before = hash_tree(&source)?;
    let instance = root.path().join("hub");
    let mut profile = Distro::Lobby.settings();
    profile.storage.source = Some(source.clone());
    let engine = Engine::start(EngineConfig {
        data_dir: instance.clone(),
        port: 0,
        online_mode: false,
        view_distance: 2,
        lobby: Some(LobbyConfig {
            spawn: [4, -60, 4],
            border_diameter: 16,
            time: 6000,
        }),
        ..profile
    })
    .await?;
    let options = |name| BotOptions {
        observe_chunks: true,
        ..BotOptions::named(name)
    };
    let mut walker = Bot::connect(engine.local_addr(), options("Walker")).await?;
    let spawn = [4.5, -60.0, 4.5];
    assert_eq!(walker.position(), spawn);
    let mut chunks = BTreeMap::new();
    for _ in 0..49 {
        let BotEvent::Chunk { position, packet } = walker
            .wait_for(|e| matches!(e, BotEvent::Chunk { .. }), WAIT)
            .await?
        else {
            return Err("missing terrain".into());
        };
        if chunks.is_empty() {
            assert_eq!(position, [0, 0]);
        }
        assert!(chunks.insert(position, packet).is_none());
    }
    let center = &chunks[&[0, 0]];
    for (pos, expected) in [([5, -60, 4], (15, 0)), ([5, -61, 4], (0, 0))] {
        assert_eq!(lobby_light::light(center, pos)?, expected);
        assert_eq!(engine.light_at(pos[0], pos[1], pos[2]).await?, expected);
    }
    walker.move_to(5.5, -60.0, 4.5).await?;
    let ground = [6, -61, 4];
    let above = [6, -60, 4];
    let original = engine.loaded_block_state(ground).ok_or("no ground")?;
    assert_ne!(original, 0);
    assert_eq!(engine.loaded_block_state(above), Some(0));
    walker.dig(ground, 1).await?;
    walker
        .wait_for(|e| matches!(e, BotEvent::BlockAck(2)), WAIT)
        .await?;
    walker.use_item_on(ground, 3).await?;
    walker
        .wait_for(|e| matches!(e, BotEvent::BlockAck(3)), WAIT)
        .await?;
    assert_eq!(engine.loaded_block_state(ground), Some(original));
    assert_eq!(engine.loaded_block_state(above), Some(0));
    assert!(
        engine
            .online_players()
            .iter()
            .any(|p| p.uuid == walker.uuid() && p.x == 5.5)
    );

    let initial = engine.chunk_cache_stats();
    assert_eq!((initial.encodes, initial.entries), (49, 49));
    assert!((1..=32 * 1024 * 1024).contains(&initial.bytes));
    let mut visitor = Bot::connect(engine.local_addr(), options("Visitor")).await?;
    assert_eq!(visitor.position(), spawn);
    let mut order = Vec::new();
    while !chunks.is_empty() {
        let BotEvent::Chunk { position, packet } = visitor
            .wait_for(|e| matches!(e, BotEvent::Chunk { .. }), WAIT)
            .await?
        else {
            return Err("missing cached terrain".into());
        };
        assert_eq!(chunks.remove(&position).as_deref(), Some(packet.as_ref()));
        order.push(position);
    }
    assert_eq!(
        &order[..9],
        &[
            [0, 0],
            [1, 0],
            [1, 1],
            [0, 1],
            [-1, 1],
            [-1, 0],
            [-1, -1],
            [0, -1],
            [1, -1]
        ]
    );
    let cached = engine.chunk_cache_stats();
    assert_eq!(cached.encodes, initial.encodes);
    assert!(cached.hits >= initial.hits + 49);
    assert_eq!(
        engine.subsystem_work(),
        atoll_pumpkin::SubsystemWork::default()
    );
    assert_eq!(engine.checkpoint().await?, SaveOutcome::Discarded);
    assert!(!instance.exists());
    walker.disconnect().await?;
    visitor.disconnect().await?;
    engine.shutdown().await?;
    assert_eq!(hash_tree(&source)?, before);
    assert!(!instance.exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lobby_returns_a_falling_bot_to_the_fixed_spawn_and_enforces_its_border() -> Result {
    use atoll_pumpkin::{Distro, LobbyConfig};

    let root = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: root.path().join("hub"),
        port: 0,
        online_mode: false,
        lobby: Some(LobbyConfig {
            spawn: [-5, -62, 7],
            border_diameter: 4,
            time: 2000,
        }),
        ..Distro::Lobby.settings()
    })
    .await?;
    let mut bot = join(&engine).await?;
    let spawn = [-4.5, -62.0, 7.5];
    assert_eq!(bot.position(), spawn);
    // Consume the initial sync if the first batch preceded it.
    while bot.events().try_recv().is_ok() {}
    bot.move_to(-3.5, -62.0, 7.5).await?;
    bot.fall_by(1.0).await?;
    sleep(Duration::from_millis(55)).await;
    bot.fall_by(2.0).await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::PositionSync { position, .. } if *position == spawn),
        WAIT,
    )
    .await?;
    assert_eq!(bot.position(), spawn);
    bot.move_to(-2.5, -62.0, 7.5).await?;
    bot.wait_for(
        |e| matches!(e, BotEvent::PositionSync { position, .. } if position[0] < -2.5),
        WAIT,
    )
    .await?;
    assert!(engine.online_players().iter().all(|p| p.x < -2.5));
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
