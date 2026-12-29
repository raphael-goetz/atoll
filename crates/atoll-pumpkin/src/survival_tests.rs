//! Survival acceptance against the pinned engine, with a persistent simulated
//! player. World generation, AI, redstone and saves use the normal server paths.

use std::{sync::Arc, time::Duration};

use pumpkin_core::{
    entity::r#type::from_type,
    world::{BlockFlags, raid::RaiderType},
};
use pumpkin_data::{Block, item::Item, item_stack::ItemStack};
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_world::{chunk_system::ChunkPos, world_info::data_files::read_world_gen_settings};
use tokio::time::timeout;

use crate::{Distro, Engine, EngineConfig, RunningEngine, SaveOutcome, WorldKind};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn preset_belongs_to_the_selected_profile() {
    for (profile, preset) in [
        (Distro::Lobby, WorldKind::Void),
        (Distro::Arena, WorldKind::Void),
        (Distro::Build, WorldKind::Flat),
        (Distro::Dev, WorldKind::Flat),
        (Distro::Survival, WorldKind::Normal),
    ] {
        assert_eq!(profile.settings().world, preset);
    }
    assert_eq!(EngineConfig::default().world, WorldKind::Void);
}

async fn wait_for_lamp(engine: &RunningEngine, on: bool) -> Result {
    timeout(Duration::from_secs(30), async {
        let mut properties = pumpkin_data::block_properties::RedstoneOreLikeProperties::default(
            &Block::REDSTONE_LAMP,
        );
        properties.lit = on;
        let expected = properties.to_state_id(&Block::REDSTONE_LAMP).as_u16();
        loop {
            engine.commands().try_enqueue(|_| ())?.wait().await?;
            if engine.loaded_block_state([9, 300, 8]) == Some(expected) {
                return Ok::<_, crate::CommandError>(());
            }
        }
    })
    .await??;
    Ok(())
}

#[cfg(unix)]
#[test]
fn unreadable_player_link_is_not_a_missing_record() -> Result {
    use pumpkin_core::data::player_server::ServerPlayerData;

    let dir = tempfile::tempdir()?;
    let storage = ServerPlayerData::new(dir.path(), Duration::ZERO, true);
    let id = uuid::Uuid::new_v4();
    assert!(storage.load_data(&id)?.is_none());
    std::os::unix::fs::symlink("missing", dir.path().join(format!("{id}.dat")))?;
    assert!(storage.load_data(&id).is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn unreadable_player_data_does_not_replace_a_persistent_inventory() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..EngineConfig::default()
    })
    .await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let join = || {
        engine.server.spawn_simulated_player_with_persistence(
            &world,
            "Saved",
            Vector3::new(0.5, 80., 0.5),
            GameMode::Creative,
            true,
        )
    };
    let player = join().await?;
    player.set_held_item(Hand::Right, ItemStack::new(13, &Item::DIAMOND))?;
    let id = player.player().gameprofile.id;
    player.disconnect().await?;
    let players = dir.path().join("world/players");
    for path in [
        players.join(format!("data/{id}.dat")),
        players.join(format!("advancements/{id}.json")),
    ] {
        let saved = std::fs::read(&path)?;
        let damaged = &saved[..saved.len() / 2];
        std::fs::write(&path, damaged)?;
        let attempt = join().await;
        engine.checkpoint().await?;
        assert_eq!(std::fs::read(&path)?, damaged);
        assert!(attempt.is_err());
        assert!(engine.server.get_player_by_uuid(id).is_none());
        std::fs::write(&path, saved)?;
    }
    let restored = join().await?;
    assert_eq!(restored.inventory_count(&Item::DIAMOND), 13);
    restored.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

async fn saving_engine(
    dir: &std::path::Path,
) -> std::result::Result<RunningEngine, crate::EngineError> {
    Engine::start(EngineConfig {
        data_dir: dir.into(),
        online_mode: false,
        port: 0,
        ..EngineConfig::default()
    })
    .await
}

async fn join_saved(
    engine: &RunningEngine,
) -> std::result::Result<Arc<pumpkin_core::entity::player::simulated_player::SimulatedPlayer>, String>
{
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let at = Vector3::new(0.5, 80., 0.5);
    engine
        .server
        .spawn_simulated_player_with_persistence(&world, "Saved", at, GameMode::Creative, true)
        .await
}

/// The player is out of the world but their inventory is not on the disk yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn nobody_comes_back_before_their_last_save_has_ended() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = saving_engine(dir.path()).await?;
    let player = join_saved(&engine).await?;
    player.set_held_item(Hand::Right, ItemStack::new(13, &Item::DIAMOND))?;
    let id = player.player().gameprofile.id;
    {
        // Drive the disconnect by hand and stop it between the removal and the end.
        let mut leaving = Box::pin(player.disconnect());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        while engine.server.get_player_by_uuid(id).is_some() {
            assert!(leaving.as_mut().poll(&mut cx).is_pending());
            tokio::task::yield_now().await;
        }
        assert!(join_saved(&engine).await.is_err());
        leaving.await?;
    }
    // Of two logins at once, one gets the inventory.
    let (one, two) = tokio::join!(join_saved(&engine), join_saved(&engine));
    let back = match (one, two) {
        (Ok(player), Err(_)) | (Err(_), Ok(player)) => player,
        _ => return Err("one of two logins must be refused".into()),
    };
    assert_eq!(back.inventory_count(&Item::DIAMOND), 13);
    back.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// The disk refuses the first tries of the save after which the next login reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_last_save_that_fails_is_tried_again() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = saving_engine(dir.path()).await?;
    let player = join_saved(&engine).await?;
    player.set_held_item(Hand::Right, ItemStack::new(13, &Item::DIAMOND))?;
    let id = player.player().gameprofile.id;
    // A folder stands where the new file is written.
    let new = dir.path().join(format!("world/players/data/{id}.dat.new"));
    std::fs::create_dir(&new)?;
    let (left, freed) = tokio::join!(player.disconnect(), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::remove_dir(&new)
    });
    freed?;
    left?;
    let back = join_saved(&engine).await?;
    assert_eq!(back.inventory_count(&Item::DIAMOND), 13);
    back.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn failed_logout_does_not_reopen_the_previous_inventory() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = saving_engine(dir.path()).await?;
    let first = join_saved(&engine).await?;
    let id = first.player().gameprofile.id;
    first.set_held_item(Hand::Right, ItemStack::new(1, &Item::DIAMOND))?;
    first.disconnect().await?;
    let next = join_saved(&engine).await?;
    next.set_held_item(Hand::Right, ItemStack::EMPTY.clone())?;
    let temp = dir.path().join(format!("world/players/data/{id}.dat.new"));
    std::fs::create_dir(&temp)?;
    assert!(next.disconnect().await.is_err());
    std::fs::remove_dir(temp)?;
    assert!(join_saved(&engine).await.is_err());
    let storage = &engine.server.player_data_storage;
    assert!(storage.load_data(&id).is_err());
    assert!(storage.load_data(&uuid::Uuid::new_v4())?.is_none());
    assert!(engine.shutdown().await.is_err());
    Ok(())
}

#[test]
fn a_player_file_that_ends_early_or_has_a_wrong_shape_is_not_read() -> Result {
    use pumpkin_core::data::player_server::ServerPlayerData;
    use pumpkin_nbt::{compound::NbtCompound, nbt_compress::write_gzip_compound_tag, tag::NbtTag};

    let dir = tempfile::tempdir()?;
    let storage = ServerPlayerData::new(dir.path(), Duration::ZERO, true);
    let id = uuid::Uuid::new_v4();
    let file = dir.path().join(format!("{id}.dat"));
    let item = |count: i32| {
        let mut item = NbtCompound::new();
        item.put_byte("Slot", 0);
        item.put_string("id", "minecraft:diamond".into());
        item.put_int("count", count);
        item
    };
    let list = |item: NbtCompound| NbtTag::List(vec![NbtTag::Compound(item)]);
    let save = |field: Option<(&str, NbtTag)>| -> Result {
        let mut data = NbtCompound::new();
        if let Some((field, value)) = field {
            data.put(field, value);
        }
        Ok(write_gzip_compound_tag(
            data,
            std::fs::File::create(&file)?,
        )?)
    };
    // What is not there is not damaged.
    save(None)?;
    assert!(storage.load_data(&id)?.is_some());
    for field in ["Inventory", "EnderItems"] {
        for good in [list(item(3)), NbtTag::List(Vec::new())] {
            save(Some((field, good)))?;
            assert!(storage.load_data(&id)?.is_some(), "{field}");
        }
        let mut no_slot = item(1);
        no_slot.put("Slot", NbtTag::Int(0));
        let mut elsewhere = item(1);
        elsewhere.put_byte("Slot", 90);
        for bad in [
            NbtTag::Int(1),
            NbtTag::List(vec![NbtTag::Int(1)]),
            NbtTag::List(vec![NbtTag::Compound(item(1)), NbtTag::Compound(item(2))]),
            list(item(-1)),
            list(no_slot),
            list(elsewhere),
        ] {
            save(Some((field, bad)))?;
            assert!(storage.load_data(&id).is_err(), "{field}");
        }
    }
    // Each legacy slot works on its own, but cannot overwrite its alias.
    for (current, legacy) in [(36, 100), (37, 101), (38, 102), (39, 103), (40, -106)] {
        let mut a = item(1);
        a.put_byte("Slot", legacy);
        save(Some(("Inventory", list(a.clone()))))?;
        assert!(storage.load_data(&id)?.is_some());
        let mut b = item(2);
        b.put_byte("Slot", current);
        let both = NbtTag::List(vec![NbtTag::Compound(a), NbtTag::Compound(b)]);
        save(Some(("Inventory", both)))?;
        assert!(storage.load_data(&id).is_err());
    }
    let mut equipment = NbtCompound::new();
    equipment.put_compound("head", item(-1));
    save(Some(("equipment", NbtTag::Compound(equipment))))?;
    assert!(storage.load_data(&id).is_err());
    let mut stats = NbtCompound::new();
    stats.put_int("1:2", 7);
    save(Some(("Statistics", NbtTag::Compound(stats.clone()))))?;
    assert!(storage.load_data(&id)?.is_some());
    stats.put_string("1:3", "many".into());
    save(Some(("Statistics", NbtTag::Compound(stats))))?;
    assert!(storage.load_data(&id).is_err());

    // Complete gzip data around a document without its end: the first one holds
    // nothing at all, the second one a whole score.
    for early in [
        &[
            31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 1, 3, 0, 252, 255, 10, 0, 0, 196, 92, 214, 242, 3,
            0, 0, 0,
        ][..],
        &[
            31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 1, 15, 0, 240, 255, 10, 0, 0, 3, 0, 5, 83, 99, 111,
            114, 101, 0, 0, 0, 7, 246, 64, 114, 192, 15, 0, 0, 0,
        ][..],
        // The last byte of the score is missing.
        &[
            31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 1, 14, 0, 241, 255, 10, 0, 0, 3, 0, 5, 83, 99, 111,
            114, 101, 0, 0, 0, 94, 43, 70, 199, 14, 0, 0, 0,
        ][..],
    ] {
        std::fs::write(&file, early)?;
        assert!(storage.load_data(&id).is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn saves_of_the_same_advancements_do_not_meet() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = saving_engine(dir.path()).await?;
    let player = join_saved(&engine).await?;
    let mut saves = tokio::task::JoinSet::new();
    for _ in 0..64 {
        let manager = Arc::clone(&engine.server.advancement_manager);
        let player = Arc::clone(player.player());
        saves.spawn(async move { manager.save_player(&player).await });
    }
    while let Some(saved) = saves.join_next().await {
        saved??;
    }
    player.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_link_to_missing_advancements_is_not_replaced() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = saving_engine(dir.path()).await?;
    let player = join_saved(&engine).await?;
    let id = player.player().gameprofile.id;
    player.disconnect().await?;
    let file = dir
        .path()
        .join(format!("world/players/advancements/{id}.json"));
    std::fs::remove_file(&file)?;
    std::os::unix::fs::symlink("missing", &file)?;
    assert!(join_saved(&engine).await.is_err());
    assert!(file.is_symlink());
    std::fs::remove_file(&file)?;
    join_saved(&engine).await?.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// Nothing is saved over progress of another version, so a reward for it would
/// come again with every login.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn progress_of_another_version_gives_no_rewards() -> Result {
    use pumpkin_data::Advancement;

    let dir = tempfile::tempdir()?;
    let engine = saving_engine(dir.path()).await?;
    let player = join_saved(&engine).await?;
    let id = player.player().gameprofile.id;
    let award = |player: &pumpkin_core::entity::player::Player| {
        player
            .advancements
            .lock()
            .map(|mut own| {
                own.award(Advancement::STORY_ROOT, "crafting_table")
                    .awarded()
            })
            .map_err(|_| "advancements")
    };
    player.disconnect().await?;
    let file = dir
        .path()
        .join(format!("world/players/advancements/{id}.json"));
    // Another version can also have another shape.
    let other = br#"{"DataVersion":1,"minecraft:story/root":7}"#;
    std::fs::write(&file, other)?;
    let player = join_saved(&engine).await?;
    assert!(!award(player.player())?);
    player.disconnect().await?;
    assert_eq!(std::fs::read(&file)?, other);
    std::fs::remove_file(&file)?;
    let player = join_saved(&engine).await?;
    assert!(award(player.player())?);
    player.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// A save that dies halfway must not leave half a file, which would refuse the
/// player's next login.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_advancement_save_keeps_the_last_one() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..EngineConfig::default()
    })
    .await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let at = Vector3::new(0.5, 80., 0.5);
    let player = engine
        .server
        .spawn_simulated_player_with_persistence(&world, "Saved", at, GameMode::Creative, true)
        .await?;
    engine.checkpoint().await?;
    let id = player.player().gameprofile.id;
    let file = dir
        .path()
        .join(format!("world/players/advancements/{id}.json"));
    let saved = std::fs::read(&file)?;
    // Nothing can be written under the name of the new file.
    let new = file.with_extension("json.new");
    std::fs::create_dir(&new)?;
    assert!(engine.checkpoint().await.is_err());
    assert_eq!(std::fs::read(&file)?, saved);
    std::fs::remove_dir(&new)?;
    engine.checkpoint().await?;
    assert!(!new.exists());
    player.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn survival_generates_simulates_and_restores_player_and_terrain() -> Result {
    let dir = tempfile::tempdir()?;
    let config = EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        ..Distro::Survival.settings()
    };
    let engine = Engine::start(config.clone()).await?;
    let settings = engine.effective_settings();
    assert!(settings.player_data && settings.capabilities.chunk_saving);
    assert!(settings.capabilities.mob_ai && settings.capabilities.natural_spawning);
    assert!(settings.capabilities.redstone && settings.capabilities.block_ticks);
    let read = || read_world_gen_settings(&dir.path().join("world")).unwrap();
    let original = read();
    let overworld = "minecraft:overworld";
    assert_eq!(
        original.dimensions[overworld].generator.generator_type,
        "minecraft:noise"
    );
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    // Search outside both the origin and the actual spawn's preload area.
    let spawn = world.get_spawn_location().0.0;
    let far = ChunkPos::new(64 + (spawn.x >> 4).max(0), -64 + (spawn.z >> 4).min(0));
    // Keep the experiment's chunks resident until shutdown even when the
    // simulated player has not logged in or is between checkpoints.
    {
        let mut tickets = world.level.chunk_loading.lock().unwrap();
        tickets.add_force_ticket(ChunkPos::new(0, 0));
        tickets.send_change();
    }
    assert!(!world.level.is_chunk_generated(far).await);
    engine.load_chunk(far.x, far.y, true).await?;
    assert!(world.level.is_chunk_generated(far).await);
    assert!(engine.subsystem_work().generation_jobs > 0);
    engine.load_chunk(0, 0, true).await?;

    // Keep the experiment above natural terrain, independent of the seed.
    let setup = world.clone();
    engine
        .commands()
        .try_enqueue(move |_| {
            for x in 6..=11 {
                for z in 7..=9 {
                    setup.set_block_state(
                        &BlockPos::new(x, 299, z),
                        Block::STONE.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        })?
        .wait()
        .await?;
    let pos = Vector3::new(8.5, 300.0, 8.5);
    let player = engine
        .server
        .spawn_simulated_player_with_persistence(&world, "Survivor", pos, GameMode::Survival, true)
        .await?;
    assert_eq!(player.gamemode(), GameMode::Survival);
    player.set_held_item(Hand::Right, ItemStack::new(13, &Item::DIAMOND))?;
    let before = engine.subsystem_work();
    let target = world.clone();
    let (_, spawned) = engine
        .commands()
        .try_enqueue(move |_| {
            let entity = from_type(
                RaiderType::Pillager.entity_type(),
                Vector3::new(6.5, 300.0, 8.5),
                &target,
                uuid::Uuid::new_v4(),
            );
            let lamp = BlockPos::new(9, 300, 8);
            target.set_block_state(
                &lamp,
                Block::REDSTONE_LAMP.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            target.set_block_state(
                &lamp.east(),
                Block::REDSTONE_BLOCK.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            target.spawn_entity(entity)
        })?
        .wait()
        .await?;
    assert!(spawned);
    wait_for_lamp(&engine, true).await?;
    let target = world.clone();
    let (_, scheduled) = engine
        .commands()
        .try_enqueue(move |_| {
            let lamp = BlockPos::new(9, 300, 8);
            target.set_block_state(
                &lamp.east(),
                Block::AIR.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            target.is_block_tick_scheduled(&lamp, &Block::REDSTONE_LAMP)
        })?
        .wait()
        .await?;
    assert!(scheduled);
    wait_for_lamp(&engine, false).await?;
    assert!(engine.subsystem_work().mob_ai_steps > before.mob_ai_steps);
    let SaveOutcome::Saved { generation, .. } = engine.checkpoint().await? else {
        panic!("no player and region checkpoint");
    };
    player.disconnect().await?;
    drop((player, world));
    engine.shutdown().await?;

    // A changed launch preset must not replace an existing seed or terrain.
    let next = Engine::start(EngineConfig {
        world: WorldKind::Flat,
        ..config
    })
    .await?;
    assert_eq!(read().seed, original.seed);
    assert_eq!(
        read().dimensions[overworld].generator.generator_type,
        "minecraft:noise"
    );
    let world = Arc::clone(&next.server.worlds.load()[0]);
    {
        let mut tickets = world.level.chunk_loading.lock().unwrap();
        tickets.add_force_ticket(ChunkPos::new(0, 0));
        tickets.send_change();
    }
    next.load_chunk(0, 0, false).await?;
    let player = next
        .server
        .spawn_simulated_player_with_persistence(&world, "Survivor", pos, GameMode::Survival, true)
        .await?;
    assert_eq!(player.inventory_count(&Item::DIAMOND), 13);
    assert_eq!(
        next.loaded_block_state([9, 300, 8]),
        Some(Block::REDSTONE_LAMP.default_state.id.as_u16())
    );
    player.disconnect().await?;
    drop((player, world));
    let SaveOutcome::Saved {
        generation: reopened,
        ..
    } = next.drain(Duration::ZERO).await?
    else {
        panic!("missing shutdown checkpoint");
    };
    assert!(reopened > generation);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn late_region_writes_wait_for_publication_and_resume_even_on_error() -> Result {
    use pumpkin_world::chunk::{ChunkData, io::Dirtiable};
    use std::task::{Context, Waker};

    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..EngineConfig::default()
    })
    .await?;
    engine.checkpoint().await?;
    let root = dir.path().join("world");
    let current = root.join(".atoll/CURRENT");
    let checkpoints = root.join(".atoll/checkpoints");
    let mut regions = Vec::new();
    for (x, fail) in [(1600, false), (3200, true)] {
        let before = std::fs::read(&current)?;
        let world = Arc::clone(&engine.server.worlds.load()[0]);
        let folder = &world.level.level_folder;
        let region = folder
            .region_folder
            .strip_prefix(&folder.root_folder)?
            .join(format!("r.{}.0.pump", x / 32));
        assert!(!root.join(&region).exists());
        let chunk = ChunkData::empty_sync(x, 0);
        chunk.mark_dirty(false);
        let saved = Arc::clone(&chunk);
        let mut late = Box::pin(async move {
            world
                .level
                .write_chunks(vec![(ChunkPos::new(x, 0), saved)])
                .await;
        });
        let storage = engine.storage.upgrade().ok_or("world storage closed")?;
        let server = Arc::clone(&engine.server);
        let (_, (result, late, blocked)) = engine
            .commands()
            .try_enqueue(move |_| {
                let mut blocked = false;
                let result = server.runtime.block_on(server.checkpoint(|| {
                    // A clean write would finish in one poll without the guard.
                    // Dirty it only after checking that it waits at the entrance.
                    let mut cx = Context::from_waker(Waker::noop());
                    blocked = late.as_mut().poll(&mut cx).is_pending();
                    chunk.mark_dirty(true);
                    if fail {
                        Err("injected publication failure".into())
                    } else {
                        storage.publish().map_err(|error| error.to_string())
                    }
                }));
                (result, late, blocked)
            })?
            .wait()
            .await?;
        assert!(blocked, "late write crossed the publication boundary");
        timeout(Duration::from_secs(10), late).await?;
        assert!(root.join(&region).is_file());
        if fail {
            assert_eq!(result, Err("injected publication failure".into()));
            assert_eq!(std::fs::read(&current)?, before);
        } else {
            let SaveOutcome::Saved { digest, .. } = result? else {
                return Err("checkpoint was discarded".into());
            };
            assert!(!checkpoints.join(digest).join(&region).exists());
        }
        regions.push(region);
    }

    let SaveOutcome::Saved { digest, .. } = engine.drain(Duration::ZERO).await? else {
        return Err("shutdown checkpoint was discarded".into());
    };
    for region in regions {
        assert!(checkpoints.join(&digest).join(region).is_file());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_persistent_item_display_keeps_its_stack_across_a_restart() -> Result {
    use pumpkin_core::entity::{Entity, decoration::display::ItemDisplayEntity};
    use pumpkin_data::entity::EntityType;

    let dir = tempfile::tempdir()?;
    let config = EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..Distro::Build.settings()
    };
    let mut stack = ItemStack::new(3, &Item::DIAMOND);
    stack.set_custom_name("Shown".into());

    let engine = Engine::start(config.clone()).await?;
    engine.run_console_command("forceload add 8 8").await?;
    engine.load_chunk(0, 0, true).await?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let entity = Entity::new(
        Arc::clone(&world),
        Vector3::new(8.5, 200., 8.5),
        &EntityType::ITEM_DISPLAY,
    );
    let uuid = entity.entity_uuid;
    let display = ItemDisplayEntity::new(entity);
    display.set_item(stack.clone());
    let (_, spawned) = engine
        .commands()
        .try_enqueue(move |_| world.spawn_entity(display))?
        .wait()
        .await?;
    assert!(spawned);
    engine.drain(Duration::ZERO).await?;

    let next = Engine::start(config).await?;
    next.run_console_command("forceload add 8 8").await?;
    next.load_chunk(0, 0, false).await?;
    let world = Arc::clone(&next.server.worlds.load()[0]);
    // The forced chunk activates its saved entities on a later tick.
    let loaded = timeout(Duration::from_secs(30), async {
        loop {
            next.commands().try_enqueue(|_| ())?.wait().await?;
            if let Some(entity) = world.get_entity_by_uuid(uuid) {
                return Ok::<_, crate::CommandError>(entity);
            }
        }
    })
    .await??;
    let shown = loaded
        .cast_any()
        .downcast_ref::<ItemDisplayEntity>()
        .ok_or("not an item display")?
        .get_item();
    assert!(shown.are_equal(&stack), "the stack changed on reload");
    drop((loaded, world));
    next.shutdown().await?;
    Ok(())
}
