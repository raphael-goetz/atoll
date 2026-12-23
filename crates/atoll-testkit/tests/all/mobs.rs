//! Custom mobs against real Java sessions (CT-046): two boxes share one health
//! pool, a melee goal reaches the player, and a death happens once.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use atoll_content::{ContentId, ContentSet, ItemRegistry};
use atoll_model::{RigNode, RuntimeDisplay, RuntimeRig};
use atoll_pumpkin::{
    Distro, Engine, EngineConfig, RunningEngine, WorldKind,
    mobs::{MobContent, MobInfo, MobKind, Mobs, SpawnRefusal},
};
use atoll_testkit::{Bot, BotEvent, BotOptions, InteractionChange};
use atoll_wire::player::PlayerPacket;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::actors::{Result, removed};

const WAIT: Duration = Duration::from_secs(20);

fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

/// A mob with one visible bone. Its body box counts once and its head twice.
fn kind(n: usize, stats: &Value, goals: &Value, rules: &Value) -> Result<MobKind> {
    let definition = serde_json::from_value(json!({
        "model": id(9)?, "stats": stats, "goals": goals, "spawn_rules": rules,
        "hitboxes": [
            {"min": [-0.5, 0.0, -0.5], "max": [0.5, 1.0, 0.5]},
            {"min": [-0.5, 1.4, -0.5], "max": [0.5, 2.4, 0.5], "damage": 2.0}
        ],
        "drops": [{"item": id(5)?, "min": 2, "max": 2, "chance": 1.0}]
    }))?;
    let graph = RuntimeRig {
        nodes: vec![RigNode {
            id: "bone:body".into(),
            parent: None,
            pivot: [0.; 3],
            rotation: [0.; 3],
            display: Some(RuntimeDisplay {
                item_model: "test:rig/body".parse()?,
                scale: 1.,
                compensation: 1.,
            }),
        }],
    };
    let key = format!("test:golem_{n}").parse()?;
    Ok(MobKind::new(
        id(n)?,
        key,
        definition,
        graph,
        Vec::new(),
        &BTreeMap::new(),
    )?)
}

async fn start(
    dir: &std::path::Path,
    profile: Distro,
    kinds: Vec<MobKind>,
) -> Result<(RunningEngine, Mobs)> {
    // Mobs do not depend on the engine's own AI, which this profile lacks.
    let engine = Engine::start(EngineConfig {
        data_dir: dir.into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..profile.settings()
    })
    .await?;
    let set: ContentSet = serde_json::from_value(json!({"entries": [{
        "id": id(5)?, "schema_version": 1, "key": "test:fang", "definition": {"kind": "item",
            "data": {"display_name": [{"text": "Fang"}], "material": "minecraft:bone"}}}]}))?;
    let registry =
        ItemRegistry::compile(&set, &BTreeMap::new()).map_err(|error| format!("{error:?}"))?;
    engine
        .install_item_release(None, Arc::new(registry), "en")
        .await?;
    let mobs = engine.install_mobs(MobContent {
        release: None,
        kinds,
    })?;
    Ok((engine, mobs))
}

async fn ticks(engine: &RunningEngine, count: usize) -> Result {
    for _ in 0..count {
        engine.commands().try_enqueue(|_| ())?.wait().await?;
    }
    Ok(())
}

/// Wait tick by tick until the state of the mobs is as asked.
async fn until(engine: &RunningEngine, mut done: impl FnMut() -> bool) -> Result {
    timeout(WAIT, async {
        while !done() {
            ticks(engine, 1).await?;
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        let actors = engine.actors().stats();
        format!(
            "still waiting, mobs {:?}, actors {actors:?}",
            engine.mobs().map(|m| m.totals())
        )
    })?
}

fn only(mobs: &Mobs) -> Result<MobInfo> {
    let mut list = mobs.list();
    let mob = list.pop().ok_or("no mob")?;
    assert!(list.is_empty());
    Ok(mob)
}

async fn shown(bot: &mut Bot, boxes: &[i32]) -> Result {
    let mut left = boxes.to_vec();
    let mut display = false;
    while !left.is_empty() || !display {
        let event = bot
            .wait_for(
                |event| {
                    matches!(
                        event,
                        BotEvent::DisplaySpawned { .. }
                            | BotEvent::Interaction(InteractionChange::Spawned(..))
                    )
                },
                WAIT,
            )
            .await?;
        match event {
            BotEvent::Interaction(InteractionChange::Spawned(id, _)) => left.retain(|b| *b != id),
            _ => display = true,
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_boxes_share_one_health_pool_and_the_mob_dies_once() -> Result {
    let dir = tempfile::tempdir()?;
    let stats = json!({"max_health": 4.0, "movement_speed": 0.0, "attack_damage": 0.0,
        "hurt_cooldown_ticks": 0});
    let (engine, mobs) = start(
        dir.path(),
        Distro::Build,
        vec![kind(1, &stats, &json!([]), &json!([]))?],
    )
    .await?;
    let mut one = Bot::connect_embedded(&engine, BotOptions::named("One")).await?;
    let mut two = Bot::connect_embedded(&engine, BotOptions::named("Two")).await?;
    engine.run_console_command("gamemode survival @a").await?;
    let [x, y, z] = one.position();
    two.move_to(x, y, z).await?;
    mobs.spawn(id(1)?, [x, y, z + 2.], 180.)?;
    let actor = only(&mobs)?.actor;
    let boxes = engine.actors().hitbox_entities(actor)?;
    assert_eq!(boxes.len(), 2);
    shown(&mut one, &boxes).await?;
    shown(&mut two, &boxes).await?;

    // Level view: the head. A fist does one point, and the head counts twice.
    one.look(0., 0.).await?;
    ticks(&engine, 10).await?;
    one.attack(boxes[1]).await?;
    until(&engine, || mobs.totals().wounds == 1).await?;
    assert_eq!(only(&mobs)?.health, 2.);
    // Down to the body, from the same pool.
    one.look(0., 30.).await?;
    ticks(&engine, 10).await?;
    one.attack(boxes[0]).await?;
    until(&engine, || mobs.totals().wounds == 2).await?;
    assert_eq!(only(&mobs)?.health, 1.);
    assert_eq!(engine.item_entities().len(), 0);

    // Both strike for the last point.
    two.look(0., 30.).await?;
    ticks(&engine, 10).await?;
    let clicks = engine.actors().stats();
    let (first, second) = tokio::join!(one.attack(boxes[0]), two.attack(boxes[0]));
    first?;
    second?;
    removed(&mut one, &boxes).await?;
    removed(&mut two, &boxes).await?;
    // Each click was either a hit or refused because the box is gone.
    until(&engine, || {
        let now = engine.actors().stats();
        now.hits + now.refused > clicks.hits + clicks.refused
    })
    .await?;
    ticks(&engine, 5).await?;
    let totals = mobs.totals();
    assert_eq!((totals.wounds, totals.deaths, totals.drops), (3, 1, 1));
    assert!(mobs.list().is_empty());
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_melee_goal_walks_to_the_bot_and_hurts_it() -> Result {
    let dir = tempfile::tempdir()?;
    let stats = json!({"max_health": 20.0, "movement_speed": 0.2, "attack_damage": 3.0});
    let goals = json!([{"kind": "melee", "reach": 1.0, "cooldown_ticks": 20, "range": 16.0}]);
    let (engine, mobs) = start(
        dir.path(),
        Distro::Build,
        vec![kind(1, &stats, &goals, &json!([]))?],
    )
    .await?;
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Prey")).await?;
    // No goal reacts to a player who cannot be hurt.
    engine.run_console_command("gamemode creative @a").await?;
    let [x, y, z] = bot.position();
    mobs.spawn(id(1)?, [x, y, z + 8.], 180.)?;
    let start = only(&mobs)?;
    let boxes = engine.actors().hitbox_entities(start.actor)?;
    shown(&mut bot, &boxes).await?;
    ticks(&engine, 20).await?;
    assert!((only(&mobs)?.position[2] - start.position[2]).abs() < 1e-6);

    engine.run_console_command("gamemode survival @a").await?;
    // The bot sees the box come closer, then feels the strike.
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Interaction(InteractionChange::Moved(id, at))
                if *id == boxes[0] && at[2] < z + 5.)
        },
        WAIT,
    )
    .await?;
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Player(PlayerPacket::Health { health, .. }) if *health < 20.)
        },
        WAIT,
    )
    .await?;
    let near = only(&mobs)?;
    let gap = (near.position[2] - z).abs();
    assert!(gap < 2., "stopped {gap} blocks away");
    assert_eq!(near.home, start.home);
    assert!(mobs.totals().strikes >= 1);
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_spawn_near_a_player_up_to_their_cap() -> Result {
    let dir = tempfile::tempdir()?;
    let stats = json!({"max_health": 4.0, "movement_speed": 0.0, "attack_damage": 0.0});
    let rule = |biome: &str| json!([{"biome": biome, "min_light": 0, "max_light": 15, "weight": 1, "max_alive": 2}]);
    let none = json!([]);
    let kinds = vec![
        kind(1, &stats, &none, &rule("minecraft:plains"))?,
        kind(2, &stats, &none, &rule("minecraft:desert"))?,
    ];
    let (engine, mobs) = start(dir.path(), Distro::Dev, kinds).await?;
    let bot = Bot::connect_embedded(&engine, BotOptions::named("Lure")).await?;
    let elsewhere = Some(SpawnRefusal::Biome("minecraft:plains".into()));
    until(&engine, || {
        mobs.spawn_rules()[0].last == Some(SpawnRefusal::KindCap(2))
    })
    .await
    .map_err(|error| format!("{error}: {:?}", mobs.spawn_rules()))?;
    until(&engine, || mobs.spawn_rules()[1].last == elsewhere).await?;
    let live = mobs.list();
    assert_eq!(live.len(), 2);
    let at = bot.position();
    for mob in &live {
        assert!(mob.natural && mob.kind == id(1)?);
        let away = (mob.home[0] - at[0]).hypot(mob.home[2] - at[2]);
        assert!((11.0..33.0).contains(&away), "{away}");
    }
    let rules = mobs.spawn_rules();
    assert_eq!((rules[0].spawned, rules[1].spawned), (2, 0));
    engine.shutdown().await?;
    Ok(())
}
