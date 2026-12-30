//! Rigged actors seen by real Java sessions: per-viewer pairing by range,
//! one display per bone, updates for changed bones only and keyframe events.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_model::{
    AnimationClip, BoneAnimator, Interpolation, Keyframe, LoopMode, RigNode, RuntimeDisplay,
    RuntimeRig,
    animation::{EventPayload, TimedEvent},
    rig::{Affine, Audience, DisplayOptions, Motion, Rig, Tracking},
};
use atoll_pumpkin::{
    RunningEngine,
    actors::{ActorEvent, ActorSpec},
};
use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
use atoll_types::PlayerId;
use atoll_wire::DisplayData;
use tokio::time::{sleep, timeout};

use super::hitboxes::sample;

pub(super) type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
pub(super) const WAIT: Duration = Duration::from_secs(5);
const RANGE: f64 = 6.;

// A body with an animated child arm, both drawn.
pub(super) fn rig() -> Result<Arc<Rig>> {
    let node = |id: &str, parent, pivot| -> Result<RigNode<RuntimeDisplay>> {
        Ok(RigNode {
            id: format!("bone:{id}"),
            parent,
            pivot,
            rotation: [0.; 3],
            display: Some(RuntimeDisplay {
                item_model: format!("test:rig/{id}").parse()?,
                scale: 1.,
                compensation: 1.,
            }),
        })
    };
    let nodes = vec![
        node("body", None, [0., 8., 0.])?,
        node("arm", Some(0), [4., 4., 0.])?,
    ];
    Ok(Arc::new(Rig::new(RuntimeRig { nodes })?))
}

// Swings the arm out and back. The loop is continuous at its seam.
pub(super) fn wave() -> AnimationClip {
    let key = |time, angle| Keyframe {
        time,
        interpolation: Interpolation::Linear,
        data_points: vec![[0., 0., angle]],
    };
    AnimationClip {
        name: "wave".into(),
        length: 1.,
        loop_mode: LoopMode::Loop,
        override_previous: false,
        blend_weight: 1.,
        start_delay: 0.,
        loop_delay: 0.,
        animators: [(
            "arm".into(),
            BoneAnimator {
                rotation: vec![key(0., 0.), key(0.5, 45.), key(1., 0.)],
                ..BoneAnimator::default()
            },
        )]
        .into(),
    }
}

fn is_display(event: &BotEvent) -> bool {
    matches!(
        event,
        BotEvent::DisplaySpawned { .. } | BotEvent::DisplayData { .. }
    )
}

/// Spawn anchors and initial fields of `count` displays, by entity ID.
async fn paired(bot: &mut Bot, count: usize) -> Result<BTreeMap<i32, ([f64; 3], DisplayData)>> {
    let mut anchors = BTreeMap::new();
    let mut fields = BTreeMap::new();
    while anchors.len() < count || fields.len() < count {
        match bot.wait_for(is_display, WAIT).await? {
            BotEvent::DisplaySpawned {
                entity_id,
                position,
                ..
            } => {
                anchors.insert(entity_id, position);
            }
            BotEvent::DisplayData { entity_id, data } => {
                fields.entry(entity_id).or_insert(data);
            }
            _ => {}
        }
    }
    Ok(anchors
        .into_iter()
        .filter_map(|(id, anchor)| Some((id, (anchor, fields.remove(&id)?))))
        .collect())
}

pub(super) async fn removed(bot: &mut Bot, ids: &[i32]) -> Result {
    let mut left: BTreeSet<i32> = ids.iter().copied().collect();
    while !left.is_empty() {
        let event = bot
            .wait_for(|e| matches!(e, BotEvent::EntitiesRemoved(_)), WAIT)
            .await?;
        if let BotEvent::EntitiesRemoved(gone) = event {
            for id in gone {
                left.remove(&id);
            }
        }
    }
    Ok(())
}

async fn settle(server: &RunningEngine, name: &str, x: f64) -> Result {
    timeout(WAIT, async {
        while !server
            .online_players()
            .iter()
            .any(|p| p.name == name && (p.x - x).abs() < 0.01)
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actors_pair_by_range_send_changed_bones_and_fire_markers() -> Result {
    let run = run_scenario(async move |server| {
        timeout(Duration::from_secs(40), scenario(server)).await?
    });
    timeout(Duration::from_secs(50), run).await?
}

async fn scenario(server: &RunningEngine) -> Result {
    let mut near = Bot::connect_embedded(server, BotOptions::named("Near")).await?;
    let mut far = Bot::connect_embedded(server, BotOptions::named("Far")).await?;
    // The scenario world is void. Both viewers need to stay airborne
    // throughout several passes without triggering a flight disconnect.
    server.run_console_command("gamemode spectator @a").await?;
    let start = near.position();
    // The far bot leaves the range before the actor exists.
    far.move_to(start[0] + 10., start[1], start[2]).await?;
    settle(server, "Far", start[0] + 10.).await?;

    let rig = rig()?;
    let anchor = [start[0] + 1.5, start[1], start[2]];
    let actors = server.actors();
    let fired = Arc::new(Mutex::new(Vec::<ActorEvent>::new()));
    let sink = Arc::clone(&fired);
    let _subscription = actors.subscribe(Arc::new(move |event: &ActorEvent| {
        if let Ok(mut events) = sink.lock() {
            events.push(event.clone());
        }
    }));
    let step: EventPayload = EventPayload::Sound("test:step".parse()?);
    let mut spec = ActorSpec::new(Arc::clone(&rig), vec![wave()], anchor);
    spec.tracking = Tracking {
        near: 4.,
        range: RANGE,
        far_ticks: 4,
    };
    spec.events.insert(
        "wave".into(),
        vec![TimedEvent {
            time: 0.25,
            payload: step.clone(),
        }],
    );
    let id = actors.spawn(spec)?;
    let entities = actors.display_entities(id)?;
    assert_eq!(entities.len(), 2);

    // One display per bone, with the shared model's rest transforms.
    let seen = paired(&mut near, 2).await?;
    let expected = rig
        .pose(Affine::trs(anchor, [0.; 3], [1.; 3]), Motion::Rest)?
        .displays(DisplayOptions::default())?;
    assert_eq!(expected.items().len(), 2);
    for (entity, item) in entities.iter().zip(expected.items()) {
        let (position, data) = &seen[entity];
        assert!(
            position
                .iter()
                .zip(item.anchor)
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        let transform = item.transform;
        assert_eq!(data.translation, Some(transform.translation));
        assert_eq!(data.left_rotation, Some(transform.left_rotation));
        assert_eq!(data.scale, Some(transform.scale));
        assert_eq!(data.right_rotation, Some(transform.right_rotation));
        assert_eq!(data.item_model.as_deref(), Some(item.item_model.as_str()));
        assert_eq!(
            data.duration,
            Some(0),
            "pairing never interpolates from defaults"
        );
    }
    assert_ne!(
        seen[&entities[0]].1.translation,
        seen[&entities[1]].1.translation
    );
    // Only the near bot was paired.
    let stats = sample(server).await?;
    assert_eq!(
        (
            stats.actors,
            stats.bones,
            stats.displays,
            stats.display_spawns
        ),
        (1, 2, 2, 2)
    );

    // Playing a clip resends only the animated arm, always interpolated.
    actors.play(id, "wave")?;
    let arm = entities[1];
    let mut updates = 0;
    while updates < 10 {
        let event = near
            .wait_for(|e| matches!(e, BotEvent::DisplayData { .. }), WAIT)
            .await?;
        if let BotEvent::DisplayData { entity_id, data } = event {
            assert_eq!(entity_id, arm, "an unchanged bone was resent");
            assert!(data.duration.is_some_and(|ticks| ticks > 0));
            assert_eq!(data.item_model, None);
            updates += 1;
        }
    }
    assert!(sample(server).await?.updates >= 10);
    assert_eq!(actors.state(id)?.as_deref(), Some("wave"));

    // The 0.25 s marker fires once per one-second pass.
    timeout(WAIT, async {
        while fired.lock().map_or(0, |events| events.len()) < 2 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let events = fired.lock().map_err(|_| "poisoned")?.clone();
    assert_eq!((events[0].actor, events[0].clip.as_str()), (id, "wave"));
    assert_eq!(events[0].payload, step);
    assert_eq!(events[1].time - events[0].time, Duration::from_secs(1));
    assert_eq!(events[1].tick - events[0].tick, 20);

    // Leaving the range despawns every bone. Returning pairs again.
    near.move_to(start[0] - 6., start[1], start[2]).await?;
    removed(&mut near, &entities).await?;
    near.move_to(start[0], start[1], start[2]).await?;
    assert_eq!(paired(&mut near, 2).await?.len(), 2);

    // Removal releases the displays and stops all traffic.
    assert!(actors.remove(id));
    removed(&mut near, &entities).await?;
    assert!(!actors.remove(id));
    let stats = sample(server).await?;
    assert_eq!((stats.actors, stats.displays), (0, 0));
    assert_eq!((stats.display_spawns, stats.removals), (4, 4));
    let metrics = server.tick_registry().render_prometheus();
    assert!(metrics.contains("atoll_actors_spawned_total 1\n"));
    assert!(metrics.contains("atoll_actor_display_spawns_total 4\n"));

    // Both bots now share a position, but only the owner can see a private clip.
    far.move_to(start[0], start[1], start[2]).await?;
    settle(server, "Far", start[0]).await?;
    let mut private = ActorSpec::new(rig, vec![wave()], anchor);
    private.audience = Audience::Player(PlayerId(near.uuid()));
    let private_id = actors.spawn(private)?;
    let private_entities = actors.display_entities(private_id)?;
    let personal = paired(&mut near, 2).await?;
    assert!(private_entities.iter().all(|id| personal.contains_key(id)));
    actors.play(private_id, "wave")?;
    let update = near.wait_for(is_display, WAIT).await?;
    assert!(
        matches!(update, BotEvent::DisplayData { entity_id, .. } if entity_id == private_entities[1])
    );
    assert!(actors.remove(private_id));
    removed(&mut near, &private_entities).await?;

    // A later packet on the same connection proves we checked all earlier
    // traffic, including the out-of-range phase. A lagged reader fails.
    server
        .commands()
        .try_enqueue(|ctx| ctx.broadcast("actors cleared"))?
        .wait()
        .await?;
    let next = far
        .wait_for(
            |event| {
                is_display(event)
                    || matches!(event, BotEvent::EntitiesRemoved(gone)
                if gone.iter().any(|id| entities.contains(id) || private_entities.contains(id)))
                    || matches!(event, BotEvent::SystemMessage(text) if text == "actors cleared")
            },
            WAIT,
        )
        .await?;
    assert!(
        matches!(next, BotEvent::SystemMessage(_)),
        "unexpected actor traffic"
    );
    near.disconnect().await?;
    far.disconnect().await?;
    Ok(())
}
