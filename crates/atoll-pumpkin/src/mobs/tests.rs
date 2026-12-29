//! Mobs in a real world without a network: simulated players, real terrain
//! and the real save.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use atoll_content::ContentSet;
use atoll_model::{RigNode, RuntimeDisplay};
use pumpkin_core::entity::player::simulated_player::SimulatedPlayer;
use pumpkin_data::Block;
use pumpkin_util::{Difficulty, GameMode};
use pumpkin_world::{chunk_system::ChunkPos, world::BlockFlags};
use serde_json::{Value, json};

use super::*;
use crate::{Distro, Engine, EngineConfig, SaveOutcome, WorldKind};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn kind(n: usize, change: Value) -> MobKind {
    let mut data = json!({
        "model": id(99), "hitboxes": [{"min": [-0.5, 0.0, -0.5], "max": [0.5, 2.0, 0.5]}],
        "stats": {"max_health": 20.0, "movement_speed": 0.2, "attack_damage": 2.0}
    });
    for (field, value) in change.as_object().unwrap() {
        data[field] = value.clone();
    }
    let graph = RuntimeRig {
        nodes: vec![RigNode {
            id: "bone:body".into(),
            parent: None,
            pivot: [0.; 3],
            rotation: [0.; 3],
            display: Some(RuntimeDisplay {
                item_model: "test:rig/body".parse().unwrap(),
                scale: 1.,
                compensation: 1.,
            }),
        }],
    };
    let key = format!("test:mob_{n}").parse().unwrap();
    let definition = serde_json::from_value(data).unwrap();
    MobKind::new(id(n), key, definition, graph, Vec::new(), &BTreeMap::new()).unwrap()
}

async fn start(dir: &Path, profile: Distro) -> Result<RunningEngine> {
    Ok(Engine::start(EngineConfig {
        data_dir: dir.into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..profile.settings()
    })
    .await?)
}

fn install(engine: &RunningEngine, kinds: Vec<MobKind>) -> Result<Mobs> {
    Ok(engine.install_mobs(MobContent {
        release: None,
        kinds,
    })?)
}

async fn ticks(engine: &RunningEngine, count: usize) -> Result {
    for _ in 0..count {
        engine.commands().try_enqueue(|_| ())?.wait().await?;
    }
    Ok(())
}

/// A player on the ground at the world spawn.
async fn join(engine: &RunningEngine, name: &str) -> Result<Arc<SimulatedPlayer>> {
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let at = world.get_spawn_location().0.0;
    let at = Vector3::new(
        f64::from(at.x) + 0.5,
        f64::from(at.y),
        f64::from(at.z) + 0.5,
    );
    Ok(engine
        .server
        .spawn_simulated_player_with_persistence(&world, name, at, GameMode::Survival, false)
        .await?)
}

async fn items(engine: &RunningEngine) -> Result {
    let set: ContentSet = serde_json::from_value(json!({"entries": [{
        "id": id(50), "schema_version": 1, "key": "test:fang", "definition": {"kind": "item",
            "data": {"display_name": [{"text": "Fang"}], "material": "minecraft:bone"}}}]}))?;
    let registry = atoll_content::ItemRegistry::compile(&set, &BTreeMap::new())
        .map_err(|error| format!("{error:?}"))?;
    engine
        .install_item_release(None, Arc::new(registry), "en")
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_last_hits_in_one_tick_give_one_death_and_one_set_of_drops() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    items(&engine).await?;
    let change = json!({
        "stats": {"max_health": 1.0, "movement_speed": 0.0, "attack_damage": 0.0,
            "hurt_cooldown_ticks": 0},
        "drops": [{"item": id(50), "min": 3, "max": 3, "chance": 1.0}]
    });
    let original = kind(1, change);
    let mut next = BTreeMap::from([(id(1), (original.key.clone(), original.definition.clone()))]);
    let mobs = install(&engine, vec![original])?;
    let (one, two) = (join(&engine, "One").await?, join(&engine, "Two").await?);
    // A full attack charge for both.
    ticks(&engine, 10).await?;
    let at = one.player().get_entity().pos.load();
    let entities = engine.server.worlds.load()[0].entities.load().len();
    mobs.spawn(id(1), [at.x + 2., at.y, at.z], 0.)?;
    // The engine has no entity for the mob, so its save cannot contain one.
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    assert_eq!(world.entities.load().len(), entities);
    let actor = mobs.list()[0].actor;
    // The existing body must use exactly one roll of the table active at
    // death. A malformed edit must leave the previous table in place.
    let release = Some(ReleaseId::generate());
    next.get_mut(&id(1)).unwrap().1.drops[0].min = 5;
    assert!(matches!(
        mobs.reload_drops(release, &next),
        Err(MobError::InvalidDrop)
    ));
    next.get_mut(&id(1)).unwrap().1.drops[0].max = 5;
    let switch = mobs.reload_drops(release, &next)?;
    assert_eq!(lock(&mobs.inner.state).drops[&id(1)][0].max, 3);
    let target = Arc::clone(&mobs.inner);
    let hits = [&one, &two].map(|player| Hit {
        actor,
        hitbox: 0,
        player: PlayerId(player.player().gameprofile.id),
        ray: [[0., 200., 0.]; 2],
    });
    engine
        .commands()
        .try_enqueue(move |_| {
            switch();
            lock(&target.hits).extend(hits);
        })?
        .wait()
        .await?;
    ticks(&engine, 2).await?;
    let totals = mobs.totals();
    assert_eq!((totals.wounds, totals.absorbed), (1, 1));
    assert_eq!((totals.deaths, totals.drops), (1, 1));
    assert!(mobs.list().is_empty());
    let dropped: Vec<_> = engine.item_entities();
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].1.count, 5);
    drop((one, two, world));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mob_returns_once_with_its_identity_health_and_home() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({})), kind(2, json!({}))])?;
    let player = join(&engine, "Hunter").await?;
    let at = player.player().get_entity().pos.load();
    let first = mobs.spawn(id(1), [at.x + 3., at.y, at.z], 45.)?;
    mobs.spawn(id(2), [at.x - 3., at.y, at.z], 0.)?;
    ticks(&engine, 10).await?;
    let actor = mobs
        .list()
        .iter()
        .find(|mob| mob.id == first)
        .unwrap()
        .actor;
    lock(&mobs.inner.hits).push(Hit {
        actor,
        hitbox: 0,
        player: PlayerId(player.player().gameprofile.id),
        ray: [[0., 200., 0.]; 2],
    });
    ticks(&engine, 2).await?;
    assert_eq!(mobs.totals().wounds, 1);
    assert!(matches!(
        engine.checkpoint().await?,
        SaveOutcome::Saved { .. }
    ));
    player.disconnect().await?;
    drop(player);
    ticks(&engine, 2).await?;
    let before = mobs.list();
    let wounded = before.iter().find(|mob| mob.id == first).unwrap();
    assert!(wounded.health < 20.);
    engine.shutdown().await?;
    drop(mobs);

    // This release lacks the second kind. Its mob waits for one that has it.
    let same = |mob: &MobInfo| {
        (
            mob.id,
            mob.kind,
            mob.position,
            mob.yaw,
            mob.home,
            mob.health,
        )
    };
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let restored = mobs.list();
    assert_eq!(restored.len(), 1);
    assert_eq!(same(&restored[0]), same(wounded));
    assert_eq!((mobs.totals().restored, mobs.totals().spawned), (1, 0));
    engine.shutdown().await?;
    drop(mobs);

    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({})), kind(2, json!({}))])?;
    let restored: Vec<_> = mobs.list().iter().map(same).collect();
    assert_eq!(restored, before.iter().map(same).collect::<Vec<_>>());
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checkpoint_beside_the_game_holds_the_mobs() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let player = join(&engine, "Hunter").await?;
    let at = player.player().get_entity().pos.load();
    let spawned = mobs.spawn(id(1), [at.x + 3., at.y, at.z], 45.)?;
    let SaveOutcome::Saved { digest, .. } = engine.background_checkpoint().await.outcome? else {
        return Err("nothing saved".into());
    };
    let checkpoint = dir.path().join("world/.atoll/checkpoints").join(digest);
    let saved = store::load(&checkpoint.join(store::FILE))?;
    assert_eq!(
        saved.iter().map(|row| row.id).collect::<Vec<_>>(),
        [spawned.0]
    );
    player.disconnect().await?;
    drop((player, mobs));
    engine.shutdown().await?;
    Ok(())
}

fn rule(biome: &str, min: u8, max: u8) -> Value {
    json!({"spawn_rules": [
        {"biome": biome, "min_light": min, "max_light": max, "weight": 1, "max_alive": 2}]})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_name_the_reason_when_nothing_can_spawn() -> Result {
    let last = |mobs: &Mobs| mobs.spawn_rules()[0].last.clone();
    for (profile, expected) in [
        (Distro::Dev, SpawnRefusal::NoPlayers),
        (Distro::Build, SpawnRefusal::Disabled),
    ] {
        let dir = tempfile::tempdir()?;
        let engine = start(dir.path(), profile).await?;
        let mobs = install(&engine, vec![kind(1, rule("minecraft:plains", 0, 15))])?;
        ticks(&engine, 45).await?;
        assert_eq!(last(&mobs), Some(expected));
        assert!(mobs.list().is_empty());
        engine.shutdown().await?;
    }
    Ok(())
}

/// Load the chunks around a place and keep them. Simulated players do not.
async fn keep_loaded(engine: &RunningEngine, at: Vector3<f64>) -> Result {
    let center = BlockPos::floored(at.x, at.y, at.z).chunk_position();
    let chunks = (-1..=1).flat_map(|x| (-1..=1).map(move |z| (center.x + x, center.y + z)));
    {
        let worlds = engine.server.worlds.load();
        let mut tickets = worlds[0].level.chunk_loading.lock().unwrap();
        for (x, z) in chunks.clone() {
            tickets.add_force_ticket(ChunkPos::new(x, z));
        }
        tickets.send_change();
    }
    for (x, z) in chunks {
        engine.load_chunk(x, z, true).await?;
    }
    Ok(())
}

/// Fill a wall across the line to the mob, or take it away.
async fn wall(engine: &RunningEngine, world: &Arc<World>, feet: BlockPos, block: &Block) -> Result {
    let world = Arc::clone(world);
    let state = block.default_state.id;
    engine
        .commands()
        .try_enqueue(move |_| {
            for y in 0..3 {
                for z in -2..=2 {
                    let at = BlockPos::new(feet.0.x, feet.0.y + y, feet.0.z + z);
                    world.set_block_state(&at, state, BlockFlags::NOTIFY_ALL);
                }
            }
        })?
        .wait()
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wall_between_the_eye_and_the_box_protects_the_mob() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let player = join(&engine, "Hunter").await?;
    let at = player.player().get_entity().pos.load();
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    keep_loaded(&engine, at).await?;
    mobs.spawn(id(1), [at.x + 3., at.y, at.z], 0.)?;
    let actor = mobs.list()[0].actor;
    let strike = async || -> Result {
        let target = Arc::clone(&mobs.inner);
        let hit = Hit {
            actor,
            hitbox: 0,
            player: PlayerId(player.player().gameprofile.id),
            ray: [[at.x, at.y + 1.6, at.z], [at.x + 2.5, at.y + 1.6, at.z]],
        };
        engine
            .commands()
            .try_enqueue(move |_| lock(&target.hits).push(hit))?
            .wait()
            .await?;
        ticks(&engine, 2).await
    };
    let middle = BlockPos::floored(at.x + 1., at.y, at.z);
    wall(&engine, &world, middle, &Block::STONE).await?;
    strike().await?;
    let totals = mobs.totals();
    assert_eq!((totals.blocked, totals.wounds), (1, 0));
    wall(&engine, &world, middle, &Block::AIR).await?;
    strike().await?;
    let totals = mobs.totals();
    assert_eq!((totals.blocked, totals.wounds), (1, 1));
    player.disconnect().await?;
    drop((player, world));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_strike_follows_the_difficulty_of_the_world() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let player = join(&engine, "Target").await?;
    player.player().set_client_loaded(true);
    let at = player.player().get_entity().pos.load();
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    mobs.spawn(id(1), [at.x + 1., at.y, at.z], 0.)?;
    for (difficulty, lost) in [
        (Difficulty::Peaceful, 0.),
        (Difficulty::Easy, 3.),
        (Difficulty::Normal, 4.),
        (Difficulty::Hard, 6.),
    ] {
        let inner = Arc::clone(&mobs.inner);
        let (world, victim) = (Arc::clone(&world), Arc::clone(player.player()));
        let (_, measured) = engine
            .commands()
            .try_enqueue(move |_| {
                world.level_info.rcu(|info| {
                    let mut info = (**info).clone();
                    info.difficulty = difficulty;
                    info
                });
                let living = &victim.living_entity;
                living.hurt_cooldown.store(0, Relaxed);
                living.health.store(20.);
                let attacker = lock(&inner.state)
                    .mobs
                    .values()
                    .next()
                    .map(|m| m.body.attacker());
                if let Some(attacker) = attacker {
                    inner.apply(&world, Effect::Strike(Arc::clone(&victim), 4., attacker));
                }
                20. - living.health.load()
            })?
            .wait()
            .await?;
        assert!((measured - lost).abs() < 1e-3, "{difficulty:?}: {measured}");
    }
    assert_eq!(mobs.totals().strikes, 3);
    player.disconnect().await?;
    drop((player, world));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_game_rule_and_the_border_stop_mobs() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Dev).await?;
    let mobs = install(&engine, vec![kind(1, rule("minecraft:plains", 0, 15))])?;
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = false;
        info
    });
    ticks(&engine, 45).await?;
    let last = mobs.spawn_rules()[0].last.clone();
    assert_eq!(last, Some(SpawnRefusal::GameRule));

    assert!(in_border(&world, 200., 0.));
    {
        let border = world.worldborder.lock();
        border.unwrap().set_diameter(&world, 100., None);
    }
    assert!(in_border(&world, 49., 0.));
    assert!(!in_border(&world, 51., 0.));
    drop(world);
    engine.shutdown().await?;
    Ok(())
}

/// A player on the ground near the world spawn, with loaded chunks around.
/// The height of the world spawn is not the ground of a flat world.
async fn join_on_ground(engine: &RunningEngine, name: &str) -> Result<Arc<SimulatedPlayer>> {
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let spawn = world.get_spawn_location().0.0;
    let (x, z) = (f64::from(spawn.x) + 0.5, f64::from(spawn.z) + 0.5);
    keep_loaded(engine, Vector3::new(x, 0., z)).await?;
    let feet = (-60..=100)
        .rev()
        .step_by(16)
        .find_map(|y| ground(&world, x, f64::from(y), z))
        .ok_or("no ground at the spawn")?;
    let at = Vector3::new(x, f64::from(feet.0.y), z);
    Ok(engine
        .server
        .spawn_simulated_player_with_persistence(&world, name, at, GameMode::Survival, false)
        .await?)
}

/// Run the server until the first spawn rule has this reason.
async fn refused(engine: &RunningEngine, mobs: &Mobs, expected: &SpawnRefusal) -> Result {
    let mut seen = Vec::new();
    for _ in 0..60 {
        ticks(engine, 20).await?;
        let last = mobs.spawn_rules()[0].last.clone();
        if last.as_ref() == Some(expected) {
            return Ok(());
        }
        seen.push(last);
    }
    Err(format!("expected {expected:?}, saw {seen:?}").into())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mobs_neither_appear_nor_walk_outside_the_border() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Dev).await?;
    let walker = json!({"goals": [{"kind": "wander", "radius": 8}]});
    let far = kind(1, rule("minecraft:plains", 0, 15));
    let mobs = install(&engine, vec![far, kind(2, walker)])?;
    let player = join_on_ground(&engine, "Hunter").await?;
    let at = player.player().get_entity().pos.load();
    let world = Arc::clone(&engine.server.worlds.load()[0]);

    // It walks while its surroundings are inside.
    let home = [at.x + 14., at.y, at.z];
    let walker = mobs.spawn(id(2), home, 0.)?;
    let position = || {
        let all = mobs.list();
        all.iter()
            .find(|mob| mob.id == walker)
            .map(|mob| mob.position)
    };
    let moved = |from: [f64; 3]| position().is_some_and(|now| distance(now, from) > 0.5);
    for _ in 0..60 {
        ticks(&engine, 20).await?;
        if moved(home) {
            break;
        }
    }
    assert!(moved(home), "{:?}", position());

    // Every place around it and around the player is outside now.
    {
        let mut border = world.worldborder.lock().unwrap();
        border.set_center(&world, at.x, at.z);
        border.set_diameter(&world, 2., None);
    }
    ticks(&engine, 5).await?;
    let stopped = position().ok_or("no walker")?;
    refused(&engine, &mobs, &SpawnRefusal::Border).await?;
    ticks(&engine, 200).await?;
    assert!(!moved(stopped), "{stopped:?} {:?}", position());
    player.disconnect().await?;
    drop((player, world));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_server_is_the_reason_of_a_rule_that_fits() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Dev).await?;
    let ruled = kind(1, rule("minecraft:plains", 0, 15));
    let mobs = install(&engine, vec![ruled, kind(2, json!({}))])?;
    let player = join_on_ground(&engine, "Hunter").await?;
    let at = player.player().get_entity().pos.load();
    // The rule can place some of them, so fill up until the server refuses.
    while !matches!(
        mobs.spawn(id(2), [at.x, at.y + 200., at.z], 0.),
        Err(MobError::Full)
    ) {}
    assert_eq!(mobs.list().len(), MAX_MOBS);
    let full = SpawnRefusal::Rejected(MobError::Full.to_string());
    refused(&engine, &mobs, &full).await?;
    assert_eq!(mobs.list().len(), MAX_MOBS);
    player.disconnect().await?;
    drop(player);
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_world_keeps_a_limited_number_of_mobs_without_a_kind() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let row = store::Row {
        id: Uuid::nil(),
        kind: id(1),
        position: [0., 80., 0.],
        yaw: 0.,
        home: [0., 80., 0.],
        health: 5.,
        natural: false,
    };
    let rows = (0..=MAX_ABSENT).map(|n| store::Row {
        id: Uuid::from_u128(n as u128),
        ..row.clone()
    });
    let path = {
        let worlds = engine.server.worlds.load();
        engine.mob_file(&worlds[0])?.ok_or("no mob file")?
    };
    store::save(&path, rows.collect())?;
    let mobs = install(&engine, Vec::new())?;
    let saved = MobCount {
        live: 0,
        saved: count(MAX_ABSENT),
    };
    assert_eq!(mobs.counts(), BTreeMap::from([(id(1), saved)]));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_handle_cannot_claim_a_saved_mob_was_removed() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let placed = mobs.spawn(id(1), [0., 80., 0.], 0.)?;
    engine.shutdown().await?;
    drop(mobs);

    let engine = start(dir.path(), Distro::Build).await?;
    let held = install(&engine, Vec::new())?;
    assert_eq!(held.counts()[&id(1)].saved, 1);
    engine.shutdown().await?;
    assert_eq!(held.clear(None), MobCount::default());
    drop(held);

    let engine = start(dir.path(), Distro::Build).await?;
    let restored = install(&engine, vec![kind(1, json!({}))])?;
    assert_eq!(restored.list()[0].id, placed);
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_furniture_save_still_closes_and_saves_mobs() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    engine.install_furniture(Default::default(), Arc::new(|_| {}))?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let mob = mobs.spawn(id(1), [0., 80., 0.], 0.)?;
    let path = engine
        .mob_file(&engine.server.worlds.load()[0])?
        .ok_or("no mob file")?;
    std::fs::create_dir(path.with_file_name("atoll-furniture.json"))?;
    assert!(matches!(engine.shutdown().await, Err(EngineError::Io(_))));
    assert!(!path.with_file_name(".atoll").join("CURRENT").try_exists()?);
    assert!(mobs.list().is_empty());
    assert_eq!(store::load(&path)?[0].id, mob.0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn between_scans_only_activation_and_target_need_geometry() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let change = json!({"goals": [{"kind": "look_at_player", "range": 16.0}]});
    let mobs = install(&engine, vec![kind(1, change)])?;
    let one = join(&engine, "One").await?;
    let two = join(&engine, "Two").await?;
    let at = one.player().get_entity().pos.load();
    keep_loaded(&engine, at).await?;
    mobs.spawn(id(1), [at.x + 3., at.y, at.z], 0.)?;
    {
        let world = Arc::clone(&engine.server.worlds.load()[0]);
        let roster = players(&world);
        let mut state = lock(&mobs.inner.state);
        let live = state.mobs.values_mut().next().unwrap();
        live.target = Some(roster[1].player.gameprofile.id);
        let actor = live.actor.0;
        if (state.tick + actor).is_multiple_of(SIGHT_INTERVAL) {
            state.tick += 1;
        }
        DISTANCE_CHECKS.set(0);
        mobs.inner
            .live(&mut state, &world, &roster, &mut Vec::new());
        assert_eq!(DISTANCE_CHECKS.get(), 2);
        let tick = state.tick;
        let live = state.mobs.values_mut().next().unwrap();
        let mut looks = 0;
        let seen = sight(live, &roster, tick, &mut looks).ok_or("lost target")?;
        assert_eq!(seen.id, roster[1].player.gameprofile.id);
        assert!(sight(live, &roster[..1], tick, &mut looks).is_none());
        assert_eq!(looks, 0);
    }
    one.disconnect().await?;
    two.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clearing_takes_saved_mobs_of_missing_kinds_too() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({})), kind(2, json!({}))])?;
    mobs.spawn(id(1), [0., 80., 0.], 0.)?;
    mobs.spawn(id(2), [4., 80., 0.], 0.)?;
    {
        // One that a rule placed. Its rule places another when the kind is back.
        let world = Arc::clone(&engine.server.worlds.load()[0]);
        let mut state = lock(&mobs.inner.state);
        let place = [8., 80., 0.];
        mobs.inner
            .create(&mut state, &world, id(2), place, 0., true)?;
    }
    engine.shutdown().await?;
    drop(mobs);

    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({}))])?;
    let one = |live, saved| MobCount { live, saved };
    let expected = BTreeMap::from([(id(1), one(1, 0)), (id(2), one(0, 1))]);
    assert_eq!(mobs.counts(), expected);
    assert_eq!(mobs.clear(Some(id(2))), one(0, 1));
    assert_eq!(mobs.clear(None), one(1, 0));
    engine.shutdown().await?;
    drop(mobs);

    let engine = start(dir.path(), Distro::Build).await?;
    let mobs = install(&engine, vec![kind(1, json!({})), kind(2, json!({}))])?;
    assert!(mobs.counts().is_empty());
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mob_among_many_players_looks_only_as_far_as_it_must() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), Distro::Build).await?;
    let change = json!({"goals": [{"kind": "look_at_player", "range": 16.0}]});
    let mobs = install(&engine, vec![kind(1, change)])?;
    let mut crowd = Vec::new();
    for name in ["One", "Two", "Three", "Four"] {
        crowd.push(join(&engine, name).await?);
    }
    let at = crowd[0].player().get_entity().pos.load();
    keep_loaded(&engine, at).await?;
    mobs.spawn(id(1), [at.x + 3., at.y, at.z], 0.)?;
    // It acts once the terrain around it is ready, and turns to the players,
    // who stand to its west.
    let mut passed = 0_u64;
    while (mobs.list()[0].yaw.rem_euclid(360.) - 90.).abs() > 5. {
        assert!(passed < 400, "looks towards {}", mobs.list()[0].yaw);
        ticks(&engine, 1).await?;
        passed += 1;
    }
    let start = mobs.totals().looks;
    assert!((1..=passed / 4 + 1).contains(&start), "{start} in {passed}");
    ticks(&engine, 40).await?;
    // All four are in view. The nearest one is enough, every fourth tick.
    let looks = mobs.totals().looks - start;
    assert!(looks <= 11, "{looks} looks");
    for player in crowd {
        player.disconnect().await?;
    }
    engine.shutdown().await?;
    Ok(())
}
