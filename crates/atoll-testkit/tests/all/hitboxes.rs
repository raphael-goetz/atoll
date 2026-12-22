//! Hitboxes of actors against real Java sessions (RT-020, CT-045): the trace
//! of pairings and removals, one event per valid click, none for the rest.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use atoll_model::rig::{Audience, HitboxShape, Tracking};
use atoll_pumpkin::{
    Distro, Engine, MatchTemplate, RunningEngine,
    actors::{
        ActorHit, ActorId, ActorSpec, ActorStats, Actors, HitboxEvent, HitboxId, Interaction,
        Subscription,
    },
};
use atoll_testkit::{Bot, BotEvent, BotOptions, InteractionChange, run_scenario};
use atoll_types::PlayerId;
use tokio::{
    sync::mpsc::{self, Receiver},
    time::{sleep, timeout},
};

use super::actors::{Result, WAIT, removed, rig, wave};

const NODE: &str = "test:actor.hit";
// Creative reach is five blocks, and the server adds one.
const BEYOND: f64 = 6.5;

/// A box straight ahead of a player at the actor's position looking along
/// positive Z. It spans the eye height of 1.62 blocks.
fn ahead(z: f64) -> HitboxShape {
    HitboxShape {
        min: [-0.5, 0., z],
        max: [0.5, 3., z + 1.],
        node: None,
    }
}

/// The listener runs on the tick, so it only hands the event to a bounded
/// queue. No scenario leaves this many unread, and a lost event would break
/// the exact sequence each one expects.
fn subscribe(actors: &Actors) -> (Subscription, Receiver<HitboxEvent>) {
    let (send, events) = mpsc::channel(64);
    let subscription = actors.subscribe_hitboxes(Arc::new(move |event: &HitboxEvent| {
        let _ = send.try_send(*event);
    }));
    (subscription, events)
}

async fn next(events: &mut Receiver<HitboxEvent>) -> Result<HitboxEvent> {
    Ok(timeout(WAIT, events.recv()).await?.ok_or("closed")?)
}

async fn next_hit(events: &mut Receiver<HitboxEvent>) -> Result<ActorHit> {
    match next(events).await? {
        HitboxEvent::Hit(hit) => Ok(hit),
        other => Err(format!("expected a hit, got {other:?}").into()),
    }
}

/// The boxes of one actor, which report in order and without gaps.
async fn trace(
    events: &mut Receiver<HitboxEvent>,
    actor: ActorId,
    boxes: usize,
    event: impl Fn(HitboxId) -> HitboxEvent,
) -> Result {
    for index in 0..boxes {
        assert_eq!(next(events).await?, event(HitboxId { actor, index }));
    }
    Ok(())
}

/// Wait until the server has the player at this position.
async fn arrive(server: &RunningEngine, name: &str, [x, y, z]: [f64; 3]) -> Result {
    timeout(WAIT, async {
        while !server.online_players().iter().any(|p| {
            p.name == name
                && (p.x - x).abs() < 0.01
                && (p.y - y).abs() < 0.01
                && (p.z - z).abs() < 0.01
        }) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn refusals(server: &RunningEngine, expected: u64) -> Result {
    timeout(WAIT, async {
        while server.actors().stats().refused < expected {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(server.actors().stats().refused, expected);
    Ok(())
}

/// Every listed box with its base position and size.
async fn appeared(bot: &mut Bot, ids: &[i32]) -> Result {
    let mut left: BTreeSet<(i32, bool)> = ids
        .iter()
        .flat_map(|&id| [(id, false), (id, true)])
        .collect();
    while !left.is_empty() {
        let event = bot
            .wait_for(|event| matches!(event, BotEvent::Interaction(_)), WAIT)
            .await?;
        match event {
            BotEvent::Interaction(InteractionChange::Spawned(id, _)) => left.remove(&(id, false)),
            BotEvent::Interaction(InteractionChange::Sized(id, width, height)) => {
                assert!(width > 0. && height > 0.);
                left.remove(&(id, true))
            }
            _ => false,
        };
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hitboxes_follow_pairings_and_only_valid_clicks_count() -> Result {
    let run = run_scenario(async move |server| {
        timeout(Duration::from_secs(60), scenario(server)).await?
    });
    timeout(Duration::from_secs(70), run).await?
}

async fn scenario(server: &RunningEngine) -> Result {
    let mut near = Bot::connect_embedded(server, BotOptions::named("Near")).await?;
    let mut far = Bot::connect_embedded(server, BotOptions::named("Far")).await?;
    // Creative players may stay in the air of the void world, and can click.
    server.run_console_command("gamemode creative @a").await?;
    let start = near.position();
    let me = PlayerId(near.uuid());
    // Behind the boxes and facing them: too far from the actor to be shown it,
    // but within creative reach of its box.
    let behind = [start[0], start[1], start[2] + 9.];
    far.move_to(behind[0], behind[1], behind[2]).await?;
    arrive(server, "Far", behind).await?;
    near.look(0., 0.).await?;
    far.look(180., 0.).await?;

    let actors = server.actors();
    let (_subscription, mut events) = subscribe(&actors);
    let rig = rig()?;
    let spec = |hitboxes| {
        let mut spec = ActorSpec::new(Arc::clone(&rig), vec![wave()], start);
        spec.tracking = Tracking {
            near: 4.,
            range: 6.,
            far_ticks: 4,
        };
        spec.hitboxes = hitboxes;
        spec
    };

    // Two overlapping boxes. The second follows the body bone, whose pivot is
    // half a block up, and is closer to the player.
    let front = HitboxShape {
        min: [-0.5, -0.5, 2.5],
        max: [0.5, 2.5, 3.5],
        node: Some(0),
    };
    let id = actors.spawn(spec(vec![ahead(3.), front]))?;
    let boxes = actors.hitbox_entities(id)?;
    let displays = actors.display_entities(id)?;
    assert_eq!(boxes.len(), 2);
    trace(&mut events, id, 2, |hitbox| HitboxEvent::Paired(me, hitbox)).await?;
    appeared(&mut near, &boxes).await?;

    // The client names the box behind. The ray decides, and gives one event.
    near.attack(boxes[0]).await?;
    let hit = next_hit(&mut events).await?;
    assert_eq!((hit.player, hit.action), (me, Interaction::Attack));
    assert_eq!(
        hit.hitbox,
        HitboxId {
            actor: id,
            index: 1
        }
    );
    assert!((hit.distance - 2.5).abs() < 1e-6);
    near.interact(boxes[1]).await?;
    assert_eq!(next_hit(&mut events).await?.action, Interaction::Use);

    // Forged IDs and the ID of a bone do nothing. Packets of one connection
    // stay in order, so the next event has to be the use that follows them.
    for forged in [i32::MAX, -5, 0, displays[0]] {
        near.attack(forged).await?;
    }
    near.interact(boxes[0]).await?;
    assert_eq!(next_hit(&mut events).await?.action, Interaction::Use);
    assert_eq!((actors.stats().hits, actors.stats().refused), (3, 0));

    // Looking away misses, even though the client names a box.
    near.look(180., 0.).await?;
    near.attack(boxes[0]).await?;
    refusals(server, 1).await?;
    near.look(0., 0.).await?;
    // A viewer the actor was never shown to. Its view meets the box after five
    // of six allowed blocks, so only the pairing check refuses it.
    far.attack(boxes[0]).await?;
    refusals(server, 2).await?;

    // Out of range every box is withdrawn, and its ID is worthless.
    near.move_to(start[0] - 7., start[1], start[2]).await?;
    trace(&mut events, id, 2, |hitbox| {
        HitboxEvent::Removed(me, hitbox)
    })
    .await?;
    removed(&mut near, &boxes).await?;
    near.attack(boxes[0]).await?;
    refusals(server, 3).await?;
    near.move_to(start[0], start[1], start[2]).await?;
    trace(&mut events, id, 2, |hitbox| HitboxEvent::Paired(me, hitbox)).await?;
    appeared(&mut near, &boxes).await?;
    assert!(actors.remove(id));
    trace(&mut events, id, 2, |hitbox| {
        HitboxEvent::Removed(me, hitbox)
    })
    .await?;
    removed(&mut near, &boxes).await?;

    // A box beyond the reach. The stale IDs from before stay without effect.
    let distant = actors.spawn(spec(vec![ahead(BEYOND)]))?;
    let wall = actors.hitbox_entities(distant)?;
    assert!(wall.iter().all(|id| !boxes.contains(id)));
    trace(&mut events, distant, 1, |hitbox| {
        HitboxEvent::Paired(me, hitbox)
    })
    .await?;
    near.attack(boxes[0]).await?;
    near.attack(wall[0]).await?;
    refusals(server, 4).await?;
    assert!(actors.remove(distant));
    trace(&mut events, distant, 1, |hitbox| {
        HitboxEvent::Removed(me, hitbox)
    })
    .await?;

    // Permission is read for every click.
    let mut guarded = spec(vec![ahead(2.)]);
    guarded.permission = Some(NODE.into());
    let guarded = actors.spawn(guarded)?;
    let target = actors.hitbox_entities(guarded)?[0];
    trace(&mut events, guarded, 1, |hitbox| {
        HitboxEvent::Paired(me, hitbox)
    })
    .await?;
    server.set_player_permission(near.uuid(), NODE, false);
    near.attack(target).await?;
    refusals(server, 5).await?;
    server.set_player_permission(near.uuid(), NODE, true);
    near.attack(target).await?;
    assert_eq!(next_hit(&mut events).await?.hitbox.actor, guarded);
    assert!(actors.remove(guarded));
    trace(&mut events, guarded, 1, |hitbox| {
        HitboxEvent::Removed(me, hitbox)
    })
    .await?;

    // A private actor next to both. Only its owner sees or hits it. Its box
    // moves with the arm.
    far.move_to(start[0], start[1], start[2]).await?;
    arrive(server, "Far", start).await?;
    far.look(0., 0.).await?;
    let mut private = spec(vec![
        ahead(2.),
        HitboxShape {
            min: [1., 0., -0.5],
            max: [2., 1., 0.5],
            node: Some(1),
        },
    ]);
    private.audience = Audience::Player(me);
    let private = actors.spawn(private)?;
    let hidden = actors.hitbox_entities(private)?;
    trace(&mut events, private, 2, |hitbox| {
        HitboxEvent::Paired(me, hitbox)
    })
    .await?;
    far.attack(hidden[0]).await?;
    refusals(server, 6).await?;
    actors.play(private, "wave")?;
    near.wait_for(
        |event| {
            matches!(event, BotEvent::Interaction(InteractionChange::Moved(id, _))
                if *id == hidden[1])
        },
        WAIT,
    )
    .await?;
    near.attack(hidden[0]).await?;
    let hit = next_hit(&mut events).await?;
    assert_eq!((hit.player, hit.hitbox.index), (me, 0));
    assert!(actors.remove(private));
    trace(&mut events, private, 2, |hitbox| {
        HitboxEvent::Removed(me, hitbox)
    })
    .await?;

    let stats = actors.stats();
    assert_eq!((stats.hits, stats.refused), (5, 6));
    assert_eq!((stats.hitbox_spawns, stats.hitbox_removals), (8, 8));

    // Everything sent to the other viewer came before this message.
    server
        .commands()
        .try_enqueue(|ctx| ctx.broadcast("hitboxes cleared"))?
        .wait()
        .await?;
    let seen = far
        .wait_for(
            |event| {
                matches!(event, BotEvent::Interaction(_))
                    || matches!(event, BotEvent::EntitiesRemoved(gone)
                        if gone.iter().any(|id| boxes.contains(id) || hidden.contains(id)))
                    || matches!(event, BotEvent::SystemMessage(text) if text == "hitboxes cleared")
            },
            WAIT,
        )
        .await?;
    assert!(
        matches!(seen, BotEvent::SystemMessage(_)),
        "a hidden hitbox reached another viewer: {seen:?}"
    );
    assert!(events.try_recv().is_err(), "an extra hitbox event");
    near.disconnect().await?;
    far.disconnect().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_actor_means_no_actor_work_and_no_hitbox_means_no_hitbox_work() -> Result {
    let run = run_scenario(async move |server| -> Result {
        let mut bot = Bot::connect_embedded(server, BotOptions::named("Idle")).await?;
        server.run_console_command("gamemode creative @a").await?;
        bot.attack(12_345_678).await?;
        for _ in 0..20 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        let actors = server.actors();
        assert_eq!(actors.stats(), ActorStats::default());

        let id = actors.spawn(ActorSpec::new(rig()?, vec![], bot.position()))?;
        bot.wait_for(
            |event| matches!(event, BotEvent::DisplaySpawned { .. }),
            WAIT,
        )
        .await?;
        let displays = actors.display_entities(id)?;
        assert!(actors.remove(id));
        removed(&mut bot, &displays).await?;
        // The actor left in the tick that sent the removals. The next
        // boundary comes after that tick's counters.
        for _ in 0..2 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        let stats = actors.stats();
        assert_eq!(stats.actors, 0);
        assert!(stats.ticks > 0);
        assert_eq!((stats.hitbox_poses, stats.hitbox_spawns), (0, 0));
        // The last actor is gone, so the runtime is idle again.
        for _ in 0..20 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        assert_eq!(actors.stats(), stats);
        bot.disconnect().await?;
        Ok(())
    });
    timeout(Duration::from_secs(40), run).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_click_from_another_world_has_no_effect() -> Result {
    let dir = tempfile::tempdir()?;
    let mut config = Distro::Arena.settings();
    config.data_dir = dir.path().to_owned();
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    let server = Engine::start(config).await?;
    let result = timeout(Duration::from_secs(40), other_world(&server)).await;
    server.shutdown().await?;
    result?
}

async fn other_world(server: &RunningEngine) -> Result {
    let arena = server
        .create_match(MatchTemplate {
            map: "empty".into(),
            revision: 1,
            snapshot: None,
        })
        .await?;
    let name = "Outside";
    let uuid =
        uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid();
    server.place_player(uuid, arena.id)?;
    let mut bot = Bot::connect(server.local_addr(), BotOptions::named(name)).await?;
    bot.look(0., 0.).await?;

    // Same coordinates, but actors live in the instance's default world.
    let actors = server.actors();
    let (_subscription, mut events) = subscribe(&actors);
    let mut spec = ActorSpec::new(rig()?, vec![], bot.position());
    spec.hitboxes = vec![ahead(1.)];
    let id = actors.spawn(spec)?;
    let target = actors.hitbox_entities(id)?[0];
    bot.attack(target).await?;
    bot.interact(target).await?;
    refusals(server, 2).await?;
    let stats = actors.stats();
    assert_eq!((stats.hits, stats.hitbox_spawns), (0, 0));
    assert!(events.try_recv().is_err(), "an event crossed worlds");
    bot.disconnect().await?;
    Ok(())
}
