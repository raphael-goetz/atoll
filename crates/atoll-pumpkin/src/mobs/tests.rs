//! Mobs in a real world without a network: simulated players, real terrain
//! and the real save.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use atoll_content::ContentSet;
use atoll_model::{RigNode, RuntimeDisplay};
use pumpkin_core::entity::player::simulated_player::SimulatedPlayer;
use pumpkin_util::GameMode;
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
    let mobs = install(&engine, vec![kind(1, change)])?;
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
    let target = Arc::clone(&mobs.inner);
    let hits = [&one, &two].map(|player| Hit {
        actor,
        hitbox: 0,
        player: PlayerId(player.player().gameprofile.id),
    });
    engine
        .commands()
        .try_enqueue(move |_| lock(&target.hits).extend(hits))?
        .wait()
        .await?;
    ticks(&engine, 2).await?;
    let totals = mobs.totals();
    assert_eq!((totals.wounds, totals.absorbed), (1, 1));
    assert_eq!((totals.deaths, totals.drops), (1, 1));
    assert!(mobs.list().is_empty());
    let dropped: Vec<_> = engine.item_entities();
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].1.count, 3);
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
