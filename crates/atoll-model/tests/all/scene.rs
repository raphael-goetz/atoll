//! Public scene playback on a caller-controlled virtual clock.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use atoll_content::{CameraPose, CancellationPolicy, Cue, Scene, Track};
use atoll_model::scene::{Action, SceneCue, Timeline};
use serde_json::json;

fn intro() -> Arc<Scene> {
    let scene: Scene = serde_json::from_value(json!({
        "duration_ticks": 20, "cancellation": "skippable",
        "tracks": [
            {"kind": "text", "cues": [{"tick": 4, "value": [{"text": "Welcome"}]}]},
            {"kind": "camera", "cues": [
                {"tick": 0, "value": {"position": [15,2,0], "yaw": 0, "pitch": 10}},
                {"tick": 7, "value": {"position": [22,3,0], "yaw": 40, "pitch": 0}}
            ]},
            {"kind": "actor", "actor": {"kind": "rig", "id": "cnt_00000000000000000000000001"},
                "cues": [{"tick": 0, "value": "wave"}, {"tick": 7, "value": "idle"}]},
            {"kind": "event", "cues": [
                {"tick": 4, "value": "doors_open"}, {"tick": 20, "value": "arrived"}
            ]},
            {"kind": "particle", "cues": [{"tick": 7, "value": {
                "particle": "minecraft:flame", "position": [0,1,1], "count": 4
            }}]},
            {"kind": "sound", "cues": [{"tick": 4, "value": "cnt_00000000000000000000000002"}]},
            {"kind": "fade", "cues": [{"tick": 12, "value": {
                "fade_in_ticks": 2, "stay_ticks": 3, "fade_out_ticks": 3
            }}]},
            {"kind": "display", "cues": [
                {"tick": 12, "value": [{"kind":"block","block":"minecraft:glass",
                    "position":[0,1,1],"scale":[1,2,0.1]}]},
                {"tick": 18, "value":[]}
            ]}
        ]
    }))
    .unwrap();
    assert!(scene.analyze().1.is_empty());
    Arc::new(scene)
}

fn replay(scene: Arc<Scene>, ticks: impl IntoIterator<Item = u64>) -> Vec<SceneCue> {
    let mut timeline = Timeline::new(scene, 100);
    let mut seen = Vec::new();
    for now in ticks {
        while let Some(cue) = timeline.peek(now) {
            assert!(u64::from(cue.tick) + 100 <= now);
            assert!(!timeline.finished(now));
            assert_eq!(timeline.peek(now).as_ref(), Some(&cue));
            seen.push(cue);
            timeline.commit();
            timeline.commit();
        }
    }
    assert!(timeline.finished(120));
    seen
}

#[test]
fn replay_orders_by_tick_then_track_even_when_the_clock_jumps() {
    let scene = intro();
    let seen = replay(scene.clone(), 99..=120);
    assert_eq!(seen, replay(scene, [99, 102, 120]));
    let order = seen
        .iter()
        .map(|cue| {
            let kind = match &cue.action {
                Action::Camera { .. } => "camera",
                Action::Actor { clip, .. } => clip.as_str(),
                Action::Sound(_) => "sound",
                Action::Particle(_) => "particle",
                Action::Display(_) => "display",
                Action::Text(_) => "text",
                Action::Fade(_) => "fade",
                Action::Event(name) => name.as_str(),
            };
            (cue.tick, cue.track, kind)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            (0, 1, "camera"),
            (0, 2, "wave"),
            (4, 0, "text"),
            (4, 3, "doors_open"),
            (4, 5, "sound"),
            (7, 1, "camera"),
            (7, 2, "idle"),
            (7, 4, "particle"),
            (12, 6, "fade"),
            (12, 7, "display"),
            (18, 7, "display"),
            (20, 3, "arrived"),
        ]
    );
}

#[test]
fn cancelling_at_every_boundary_discards_even_prepared_simultaneous_cues() {
    let scene = intro();
    let expected = replay(scene.clone(), [120]);
    for cut in 0..expected.len() {
        let mut timeline = Timeline::new(scene.clone(), 100);
        assert!(timeline.skippable());
        for cue in &expected[..cut] {
            assert_eq!(timeline.peek(120).as_ref(), Some(cue));
            timeline.commit();
        }
        assert_eq!(timeline.peek(120).as_ref(), Some(&expected[cut]));
        assert!(timeline.cancel());
        assert!(!timeline.cancel());
        timeline.commit();
        assert_eq!(timeline.peek(120), None);
        assert_eq!(timeline.peek(u64::MAX), None);
        assert!(timeline.finished(120));
    }
}

#[test]
fn awaiting_a_chunk_holds_the_viewers_first_move_and_all_later_tracks() {
    let scene = intro();
    let mut waiting = Timeline::new(scene.clone(), 100);
    let mut other = Timeline::new(scene, 100);
    assert_eq!(waiting.peek(99), None);
    let first = waiting.peek(100).unwrap();
    let Action::Camera { from, to, .. } = &first.action else {
        unreachable!()
    };
    assert!(from.position[0] < 16.0 && to.position[0] >= 16.0);
    waiting.delay(100);
    waiting.commit();
    assert_eq!(waiting.elapsed(137), 0);
    assert_eq!(waiting.peek(137).as_ref(), Some(&first));
    waiting.delay(137);
    assert!(!waiting.finished(200));
    assert_eq!(other.elapsed(107), 7);
    assert_eq!(other.peek(107).as_ref(), Some(&first));
    assert!(other.cancel());
    assert_eq!(waiting.peek(200).as_ref(), Some(&first));
    waiting.commit();
    assert_eq!(waiting.peek(200).unwrap().track, 2);
    waiting.commit();
    assert_eq!(waiting.peek(203), None);
    assert_eq!(waiting.peek(204).unwrap().tick, 4);
    while waiting.peek(219).is_some() {
        waiting.commit();
    }
    assert!(!waiting.finished(219));
    assert_eq!(waiting.peek(220).unwrap().tick, 20);
    waiting.commit();
    assert!(waiting.finished(220));
}

fn path(points: &[(u32, f32, f32)]) -> Arc<Scene> {
    let cues = points
        .iter()
        .map(|&(tick, x, yaw)| Cue {
            tick,
            value: CameraPose {
                position: [x, 1., 0.],
                yaw,
                pitch: 0.,
            },
        })
        .collect();
    Arc::new(Scene {
        starts: None,
        origin: None,
        duration_ticks: points.last().unwrap().0,
        cancellation: CancellationPolicy::RuntimeOnly,
        tracks: vec![Track::Camera { cues }],
    })
}

#[test]
fn uneven_windows_preserve_authored_arrivals_and_full_turns() {
    let points = [
        (0, 14., 0.),
        (7, 24., 0.),
        (204, 40., 720.),
        (209, 72., 720.),
    ];
    let mut timeline = Timeline::new(path(&points), 0);
    assert!(!timeline.skippable());
    let mut previous = None;
    let mut arrivals = Vec::new();
    for now in 0..=209 {
        let Some(cue) = timeline.peek(now) else {
            continue;
        };
        let Action::Camera {
            from,
            to,
            duration_ticks,
        } = cue.action
        else {
            unreachable!()
        };
        assert_eq!(u64::from(cue.tick), now);
        if let Some((tick, pose)) = previous {
            assert_eq!(tick, cue.tick);
            assert_eq!(pose, from);
        }
        if points.iter().any(|point| point.0 == cue.tick) {
            arrivals.push((cue.tick, from.position[0], from.yaw));
        }
        assert!(duration_ticks <= 59);
        assert_eq!(duration_ticks == 0, now == 209);
        assert!((to.position[0] - from.position[0]).abs() <= 16.);
        assert!((to.yaw - from.yaw).abs() <= 170.);
        previous = Some((cue.tick + u32::from(duration_ticks), to));
        timeline.commit();
    }
    assert_eq!(arrivals, points);
    assert!(timeline.finished(209));
}

#[test]
fn endpoints_fit_the_same_chunk_neighborhood_even_at_the_speed_limit() {
    let scene = path(&[(0, -16., 0.), (4, 48., 680.)]);
    assert!(scene.analyze().1.is_empty());
    let mut timeline = Timeline::new(scene, 0);
    for now in 0..4 {
        let Some(SceneCue {
            action:
                Action::Camera {
                    from,
                    to,
                    duration_ticks,
                },
            ..
        }) = timeline.peek(now)
        else {
            unreachable!()
        };
        assert_eq!(duration_ticks, 1);
        assert_eq!(to.yaw - from.yaw, 170.);
        for origin in [-15.5, 0., 15.75] {
            let chunk = |x: f32| ((x + origin) / 16.).floor() as i32;
            assert_eq!(chunk(to.position[0]) - chunk(from.position[0]), 1);
        }
        timeline.commit();
    }
}

#[test]
fn an_unvalidated_instant_jump_never_reaches_the_camera_adapter() {
    for points in [[(0, 0., 0.), (1, 200., 0.)], [(0, 0., 0.), (1, 0., 360.)]] {
        let scene = path(&points);
        assert!(!scene.analyze().1.is_empty());
        let mut timeline = Timeline::new(scene, 0);
        assert!(timeline.peek(0).is_none());
        assert!(timeline.finished(0));
    }
}

#[test]
fn long_stationary_segment_is_lazy_and_can_be_interrupted_mid_window() {
    let mut timeline = Timeline::new(path(&[(0, 0., 0.), (u32::MAX, 0., 0.)]), 0);
    assert!(matches!(
        timeline.peek(0).unwrap().action,
        Action::Camera {
            duration_ticks: 59,
            ..
        }
    ));
    timeline.commit();
    assert_eq!(timeline.peek(58), None);
    let next = timeline.peek(59).unwrap();
    timeline.delay(59);
    assert_eq!(timeline.elapsed(200), 59);
    assert_eq!(timeline.peek(200), Some(next));
    timeline.delay(200);
    assert!(timeline.cancel());
    assert!(!timeline.cancel());
    assert_eq!(timeline.peek(u64::MAX), None);
}
