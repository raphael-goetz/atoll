//! Golden checks on the public Studio and live-actor playback API.
#![allow(clippy::unwrap_used)]

use std::{sync::Arc, time::Duration};

use atoll_model::{
    AnimationClip, BoneAnimator, Interpolation, Keyframe, LoopMode, RigNode, RuntimeDisplay,
    RuntimeRig,
    animation::*,
    rig::{
        ActorId, Affine, Audience, DisplayChange, LocalPose, Relevance, Rig, RigInstance, Viewer,
        ViewerId, ViewerIndex, WorldId,
    },
};

fn ms(time: u64) -> Duration {
    Duration::from_millis(time)
}

fn rig() -> Rig {
    Rig::new(RuntimeRig {
        nodes: ["root", "hand"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| RigNode {
                id: format!("bone:{name}"),
                parent: i.checked_sub(1),
                pivot: [0.; 3],
                rotation: [0.; 3],
                display: (i == 1).then(|| RuntimeDisplay {
                    item_model: "test:hand".parse().unwrap(),
                    scale: 1.,
                    compensation: 1.,
                }),
            })
            .collect(),
    })
    .unwrap()
}

fn key(time: f64, x: f64) -> Keyframe {
    Keyframe {
        time,
        interpolation: Interpolation::Linear,
        data_points: vec![[x, 0., 0.]],
    }
}

fn clip(name: &str, x: f64) -> AnimationClip {
    let tracks = BoneAnimator {
        position: vec![key(0., x)],
        rotation: vec![key(0., -x * 90.)],
        scale: vec![Keyframe {
            data_points: vec![[1. + x, 1., 1.]],
            ..key(0., 0.)
        }],
        ..Default::default()
    };
    AnimationClip {
        name: name.into(),
        length: 1.,
        loop_mode: LoopMode::Hold,
        override_previous: false,
        blend_weight: 1.,
        start_delay: 0.,
        loop_delay: 0.,
        animators: [("root".into(), tracks.clone()), ("hand".into(), tracks)].into(),
    }
}

fn markers<'a>(source: &'a AnimationClip, events: &[(f64, &str)]) -> Clip<'a> {
    Clip {
        events: events
            .iter()
            .map(|&(time, name)| TimedEvent {
                time,
                payload: EventPayload::Sound(format!("test:{name}").parse().unwrap()),
            })
            .collect(),
        ..source.into()
    }
}

fn labels<'a>(events: &[FiredEvent<'a>]) -> Vec<(u128, &'a str)> {
    events
        .iter()
        .map(|e| {
            let EventPayload::Sound(name) = e.payload else {
                panic!("unexpected payload")
            };
            (e.time.as_millis(), name.path())
        })
        .collect()
}

fn layer(states: &[&str]) -> Layer {
    Layer::new(
        "base",
        states[0],
        states
            .iter()
            .map(|&s| (s.into(), State::Clip(s.into())))
            .collect(),
    )
}

fn edge(to: &str, priority: i32, fade: u64, condition: Condition) -> Transition {
    Transition {
        from: None,
        to: to.into(),
        conditions: vec![condition],
        priority,
        fade: ms(fade),
        interrupt: Interrupt::HigherPriority,
    }
}

#[test]
fn golden_blend_tree_clamps_and_masked_addition_uses_identity_scale() {
    let clips = [
        clip("a", 0.),
        clip("b", 4.),
        clip("c", 12.),
        clip("lift", 2.),
    ];
    let mut base = layer(&["a"]);
    base.states.insert(
        "a".into(),
        State::Blend1D {
            parameter: "speed".into(),
            points: vec![(-1., "a".into()), (1., "b".into()), (5., "c".into())],
        },
    );
    let mut lift = layer(&["lift"]);
    lift.name = "overlay".into();
    lift.mode = LayerMode::Additive;
    lift.weight = 0.25;
    lift.mask = Some(vec!["hand".into()]);
    let rig = rig();
    let machine = Machine::new(
        &rig,
        clips.iter().map(Clip::from).collect(),
        [("speed".into(), Parameter::Float(0.))].into(),
        vec![base, lift],
    )
    .unwrap();
    let mut player = machine.player();
    for (speed, x) in [(-2., 0.), (0., 2.), (1., 4.), (2., 6.), (6., 12.)] {
        player.set("speed", Parameter::Float(speed)).unwrap();
        let frame = player.advance(ms(100)).unwrap();
        for (pose, expected) in frame.locals.iter().zip([x, x + 0.5]) {
            assert_eq!(pose.position, [expected, 0., 0.]);
            assert_eq!(pose.rotation, [-90. * expected, 0., 0.]);
            assert_eq!(pose.scale, [expected + 1., 1., 1.]);
        }
    }
    assert_eq!(player.time(), Duration::ZERO);
    assert!(player.set("speed", Parameter::Bool(true)).is_err());
    assert!(player.set("speed", Parameter::Float(f64::NAN)).is_err());
    assert!(player.set("unknown", Parameter::Trigger).is_err());
}

#[test]
fn golden_fades_obey_typed_guards_priority_and_freeze_at_interruption() {
    let clips = [
        clip("idle", 0.),
        clip("walk", 4.),
        clip("hit", 8.),
        clip("land", 12.),
    ];
    let mut base = layer(&["idle", "walk", "hit", "land"]);
    let mut walk = edge("walk", 2, 1000, Condition::Greater("speed".into(), 1.));
    walk.from = Some("idle".into());
    walk.conditions.push(Condition::Bool("ground".into(), true));
    base.transitions = vec![
        edge("land", 1, 0, Condition::Trigger("low".into())),
        walk,
        edge("hit", 3, 500, Condition::Trigger("hit".into())),
    ];
    let rig = rig();
    let machine = Machine::new(
        &rig,
        clips.iter().map(Clip::from).collect(),
        [
            ("speed".into(), Parameter::Float(2.)),
            ("ground".into(), Parameter::Bool(false)),
            ("hit".into(), Parameter::Trigger),
            ("low".into(), Parameter::Trigger),
        ]
        .into(),
        vec![base],
    )
    .unwrap();
    let mut player = machine.player();
    player.play();
    assert_eq!(player.advance(ms(250)).unwrap().locals[0].position[0], 0.);
    player.set("ground", Parameter::Bool(true)).unwrap();
    player.set("low", Parameter::Trigger).unwrap();
    assert_eq!(player.advance(ms(250)).unwrap().locals[0].position[0], 1.);
    assert_eq!(player.state("base"), Some("walk"));
    player.set("low", Parameter::Trigger).unwrap();
    assert_eq!(player.advance(ms(250)).unwrap().locals[0].position[0], 2.);
    player.set("hit", Parameter::Trigger).unwrap();
    for (delta, expected) in [(0, 2.), (125, 3.5), (125, 5.), (250, 8.)] {
        assert_eq!(
            player.advance(ms(delta)).unwrap().locals[0].position[0],
            expected
        );
    }
    assert_eq!(player.state("base"), Some("hit"));
    player.pause();
    assert_eq!(player.advance(ms(999)).unwrap().locals[0].position[0], 8.);
    assert_eq!(player.time(), ms(1250));
    for (absolute, x) in [(100, 0.), (500, 1.), (750, 2.), (1000, 5.), (1250, 8.)] {
        assert_eq!(player.scrub(ms(absolute)).unwrap().locals[0].position[0], x);
    }
    let _ = player.scrub(ms(150)).unwrap();
    player.set("ground", Parameter::Bool(false)).unwrap();
    assert_eq!(player.scrub(ms(1250)).unwrap().locals[0].position[0], 0.);
}

#[test]
fn loop_boundaries_are_ordered_in_both_directions_even_after_large_skips() {
    let mut source = clip("step", 1.);
    source.loop_mode = LoopMode::Loop;
    source.length = 0.3;
    let rig = rig();
    let machine = Machine::new(
        &rig,
        vec![markers(
            &source,
            &[(0.3, "end"), (0.1, "a"), (0.1, "b"), (0., "start")],
        )],
        Default::default(),
        vec![layer(&["step"])],
    )
    .unwrap();
    let mut player = machine.player();
    assert_eq!(labels(&player.scrub(ms(0)).unwrap().events), [(0, "start")]);
    let first = [(100, "a"), (100, "b"), (300, "end"), (300, "start")];
    assert_eq!(labels(&player.scrub(ms(300)).unwrap().events), first);
    assert!(player.scrub(ms(300)).unwrap().events.is_empty());
    assert_eq!(player.scrub(ms(300_300)).unwrap().events.len(), 4000);
    assert_eq!(
        labels(&player.scrub(ms(299_999)).unwrap().events),
        [
            (300_100, "b"),
            (300_100, "a"),
            (300_000, "start"),
            (300_000, "end")
        ]
    );
    assert_eq!(player.scrub(ms(300)).unwrap().events.len(), 999 * 4);
    assert_eq!(
        labels(&player.scrub(ms(0)).unwrap().events),
        [(100, "b"), (100, "a"), (0, "start")]
    );
    assert!(player.scrub(ms(0)).unwrap().events.is_empty());
}

#[test]
fn once_releases_hold_persists_and_loop_gap_holds_without_refiring() {
    let rig = rig();
    for mode in [LoopMode::Once, LoopMode::Hold, LoopMode::Loop] {
        let mut source = clip("rise", 2.);
        source.loop_mode = mode;
        source.start_delay = 0.25;
        source.loop_delay = 0.5;
        source
            .animators
            .get_mut("root")
            .unwrap()
            .position
            .push(key(1., 6.));
        let machine = Machine::new(
            &rig,
            vec![markers(&source, &[(0., "start"), (1., "end")])],
            Default::default(),
            vec![layer(&["rise"])],
        )
        .unwrap();
        let mut player = machine.player();
        assert_eq!(
            player.scrub(ms(200)).unwrap().locals[0],
            LocalPose::default()
        );
        let mid = player.scrub(ms(750)).unwrap();
        assert_eq!(mid.locals[0].position[0], 4.);
        assert_eq!(labels(&mid.events), [(250, "start")]);
        let end = player.scrub(ms(1250)).unwrap();
        let last = if mode == LoopMode::Once { 0. } else { 6. };
        assert_eq!(end.locals[0].position[0], last);
        assert_eq!(labels(&end.events), [(1250, "end")]);
        assert_eq!(player.scrub(ms(1500)).unwrap().locals[0].position[0], last);
        let later = player.scrub(ms(1750)).unwrap();
        if mode == LoopMode::Loop {
            assert_eq!(later.locals[0].position[0], 2.);
            assert_eq!(labels(&later.events), [(1750, "start")]);
        } else {
            assert_eq!(later.locals[0].position[0], last);
            assert!(later.events.is_empty());
        }
    }
}

#[test]
fn skipped_timed_exit_and_outgoing_events_equal_partitioned_replay() {
    let rig = rig();
    let mut a = clip("a", 1.);
    a.loop_mode = LoopMode::Loop;
    let b = clip("b", 2.);
    let mut base = layer(&["a", "b"]);
    base.transitions
        .push(edge("b", 1, 500, Condition::After(ms(750))));
    let machine = Machine::new(
        &rig,
        vec![
            markers(&a, &[(0., "a0"), (0.25, "a1"), (0.75, "a3"), (1., "end")]),
            markers(&b, &[(0., "b0"), (0.25, "b1"), (0.5, "b2")]),
        ],
        Default::default(),
        vec![base],
    )
    .unwrap();
    let expected = [
        (0, "a0"),
        (250, "a1"),
        (750, "a3"),
        (750, "b0"),
        (1000, "end"),
        (1000, "a0"),
        (1000, "b1"),
        (1250, "b2"),
    ];
    let mut preview = machine.player();
    assert_eq!(labels(&preview.scrub(ms(1500)).unwrap().events), expected);
    let backwards = preview.scrub(ms(0)).unwrap();
    assert_eq!(
        labels(&backwards.events),
        expected.into_iter().rev().collect::<Vec<_>>()
    );
    assert_eq!(
        labels(&preview.scrub(ms(1500)).unwrap().events),
        expected[1..]
    );

    let mut live = machine.actor();
    live.play();
    let mut seen = vec![];
    for _ in 0..30 {
        seen.extend(live.advance_events(ms(50)).unwrap());
    }
    assert_eq!(labels(&seen), expected);
    assert_eq!(live.advance(ms(0)).unwrap().locals[0].position[0], 2.);
    assert!(live.scrub(ms(0)).is_err());
}

#[test]
fn interrupt_cancels_both_old_clocks_and_failed_frame_preserves_trigger() {
    let rig = rig();
    let a = clip("a", 1.);
    let b = clip("b", 2.);
    let c = clip("c", 3.);
    let mut base = layer(&["a", "b", "c"]);
    base.transitions = vec![
        edge("b", 1, 1000, Condition::After(ms(250))),
        edge("c", 3, 500, Condition::Trigger("cut".into())),
    ];
    base.transitions[0].from = Some("a".into());
    let machine = Machine::new(
        &rig,
        vec![
            markers(&a, &[(0.5, "a1"), (0.75, "a2")]),
            markers(&b, &[(0.25, "b1"), (0.5, "b2")]),
            markers(&c, &[(0., "cut"), (0.25, "c1")]),
        ],
        [("cut".into(), Parameter::Trigger)].into(),
        vec![base],
    )
    .unwrap();
    let mut player = machine.player();
    assert_eq!(
        labels(&player.scrub(ms(500)).unwrap().events),
        [(500, "a1"), (500, "b1")]
    );
    player.set("cut", Parameter::Trigger).unwrap();
    player.controllers.push(Controller::LookAt {
        bone: 99,
        target: [0.; 3],
        max_yaw: 20.,
        max_pitch: 0.,
    });
    player.budget = 1;
    assert!(player.scrub(ms(2000)).is_err());
    assert_eq!(player.time(), ms(500));
    player.budget = 0;
    let frame = player.scrub(ms(2000)).unwrap();
    assert_eq!(frame.controllers.skipped, 1);
    assert_eq!(labels(&frame.events), [(500, "cut"), (750, "c1")]);
    assert!(player.scrub(ms(2000)).unwrap().events.is_empty());
    assert_eq!(
        labels(&player.scrub(ms(499)).unwrap().events),
        [(750, "c1"), (500, "cut"), (500, "b1"), (500, "a1")]
    );
}

#[test]
fn malformed_playback_names_clip_bone_state_or_parameter() {
    let rig = rig();
    let a = clip("a", 1.);
    let error = |source: &AnimationClip, base: Layer| {
        Machine::new(&rig, vec![source.into()], Default::default(), vec![base])
            .unwrap_err()
            .to_string()
    };
    let mut bad = a.clone();
    bad.animators
        .insert("ghost".into(), BoneAnimator::default());
    assert!(error(&bad, layer(&["a"])).contains("clip a, bone ghost"));
    bad = a.clone();
    bad.loop_delay = -1.;
    assert!(error(&bad, layer(&["a"])).contains("clip a"));
    bad = a.clone();
    bad.length = 0.;
    bad.loop_mode = LoopMode::Loop;
    assert!(error(&bad, layer(&["a"])).contains("loop period"));
    let mut base = layer(&["a"]);
    base.mask = Some(vec!["hand".into(), "hand".into()]);
    assert!(error(&a, base).contains("bone hand"));
    assert!(error(&a, layer(&["missing"])).contains("state missing"));
    let mut base = layer(&["a"]);
    base.transitions
        .push(edge("a", 0, 0, Condition::Trigger("gone".into())));
    assert!(error(&a, base).contains("parameter gone"));
    for clips in [
        vec![markers(&a, &[(1.01, "bad")])],
        vec![(&a).into(), (&a).into()],
    ] {
        assert!(
            Machine::new(&rig, clips, Default::default(), vec![layer(&["a"])])
                .unwrap_err()
                .to_string()
                .contains("clip a")
        );
    }
}

#[test]
fn stepped_parent_forces_distant_child_snap_through_existing_planner() {
    let rig = Arc::new(rig());
    let mut a = clip("a", 0.);
    let position = &mut a.animators.get_mut("root").unwrap().position;
    position[0].interpolation = Interpolation::Step;
    position.push(key(0.1, 16.));
    let machine = Machine::new(
        &rig,
        vec![(&a).into()],
        Default::default(),
        vec![layer(&["a"])],
    )
    .unwrap();
    let mut actor = machine.actor();
    let mut instance = RigInstance::new(
        ActorId(1),
        WorldId(1),
        rig.clone(),
        Affine::IDENTITY,
        Audience::Public,
    );
    let mut index = ViewerIndex::default();
    index
        .insert(Viewer {
            id: ViewerId(1),
            player: "0".repeat(32).parse().unwrap(),
            world: WorldId(1),
            position: [40., 0., 0.],
            party: None,
        })
        .unwrap();
    let mut plan = |tick| {
        let frame = actor.scrub(ms(tick * 50)).unwrap();
        instance
            .plan(tick, frame.motion(), &index, Relevance::Cosmetic)
            .unwrap()
    };
    assert!(matches!(
        plan(0).batches[0].changes[0],
        DisplayChange::Spawn(_)
    ));
    assert!(plan(1).visuals.is_none());
    let snap = plan(2);
    let DisplayChange::Update {
        display,
        interpolation,
    } = &snap.batches[0].changes[0]
    else {
        panic!("missing step")
    };
    assert_eq!(display.transform.translation, [1., 0., 0.]);
    assert_eq!(interpolation.duration, 0);
    assert!(plan(3).visuals.is_none());
}

#[test]
fn fading_blend_tree_keeps_its_previous_weights_and_initial_entry_markers() {
    let rig = rig();
    let a = clip("a", 0.);
    let b = clip("b", 10.);
    let c = clip("c", 2.);
    let mut base = layer(&["a", "c"]);
    base.states.insert(
        "a".into(),
        State::Blend1D {
            parameter: "speed".into(),
            points: vec![(0., "a".into()), (1., "b".into())],
        },
    );
    base.transitions = vec![
        edge("c", 1, 1000, Condition::Trigger("go".into())),
        edge("a", 2, 1000, Condition::Trigger("turn".into())),
    ];
    let machine = Machine::new(
        &rig,
        vec![
            markers(&a, &[(0., "a0"), (0.25, "a1")]),
            markers(&b, &[(0., "b0"), (0.25, "b1")]),
            markers(&c, &[(0., "c0")]),
        ],
        [
            ("speed".into(), Parameter::Float(0.)),
            ("go".into(), Parameter::Trigger),
            ("turn".into(), Parameter::Trigger),
        ]
        .into(),
        vec![base],
    )
    .unwrap();
    let mut prestart = machine.player();
    prestart.set("go", Parameter::Trigger).unwrap();
    assert_eq!(
        labels(&prestart.scrub(ms(0)).unwrap().events),
        [(0, "a0"), (0, "c0")]
    );
    assert!(prestart.scrub(ms(0)).unwrap().events.is_empty());

    let mut player = machine.player();
    let _ = player.scrub(ms(100)).unwrap();
    player.set("go", Parameter::Trigger).unwrap();
    player.set("speed", Parameter::Float(1.)).unwrap();
    let frame = player.scrub(ms(600)).unwrap();
    assert_eq!(frame.locals[0].position[0], 1.);
    assert_eq!(labels(&frame.events), [(100, "c0"), (250, "a1")]);
    player.set("turn", Parameter::Trigger).unwrap();
    let frame = player.scrub(ms(600)).unwrap();
    assert_eq!(frame.locals[0].position[0], 1.);
    assert_eq!(labels(&frame.events), [(600, "b0")]);
    assert_eq!(player.scrub(ms(1100)).unwrap().locals[0].position[0], 5.5);
}

#[test]
fn noninterruptible_fade_expires_pulses_but_rechecks_persistent_conditions() {
    let rig = rig();
    let clips = [clip("a", 0.), clip("b", 1.), clip("c", 2.)];
    let mut base = layer(&["a", "b", "c"]);
    let mut first = edge("b", 1, 500, Condition::After(ms(100)));
    first.from = Some("a".into());
    first.interrupt = Interrupt::Never;
    base.transitions = vec![
        first,
        edge("a", 20, 0, Condition::Trigger("reset".into())),
        edge("c", 10, 0, Condition::Less("speed".into(), 1.)),
    ];
    let machine = Machine::new(
        &rig,
        clips.iter().map(Clip::from).collect(),
        [
            ("speed".into(), Parameter::Float(2.)),
            ("reset".into(), Parameter::Trigger),
        ]
        .into(),
        vec![base],
    )
    .unwrap();
    let mut player = machine.player();
    let _ = player.scrub(ms(150)).unwrap();
    player.set("speed", Parameter::Float(0.)).unwrap();
    player.set("reset", Parameter::Trigger).unwrap();
    let _ = player.scrub(ms(599)).unwrap();
    assert_eq!(player.state("base"), Some("b"));
    let _ = player.scrub(ms(600)).unwrap();
    assert_eq!(player.state("base"), Some("c"));
}

#[test]
fn empty_and_partially_keyed_animators_preserve_lower_channels() {
    let rig = rig();
    let base = clip("a", 1.);
    let mut overlay = clip("b", 3.);
    overlay
        .animators
        .insert("hand".into(), BoneAnimator::default());
    let root = overlay.animators.get_mut("root").unwrap();
    root.position.clear();
    root.scale.clear();
    overlay.override_previous = true;
    overlay.blend_weight = 0.5;
    let mut upper = layer(&["b"]);
    upper.mode = LayerMode::Additive;
    upper.name = "upper".into();
    let machine = Machine::new(
        &rig,
        vec![(&base).into(), (&overlay).into()],
        Default::default(),
        vec![layer(&["a"]), upper],
    )
    .unwrap();
    let mut player = machine.player();
    let frame = player.scrub(ms(0)).unwrap();
    assert_eq!(frame.locals[1].rotation[0], -90.);
    assert_eq!(frame.locals[0].rotation[0], -180.);
    assert_eq!(frame.locals[0].position[0], 1.);
    assert_eq!(frame.locals[0].scale[0], 2.);
}

#[test]
fn event_storm_returns_an_error_without_advancing_or_dropping_the_first_marker() {
    let rig = rig();
    let mut a = clip("a", 0.);
    a.length = 1e-9;
    a.loop_mode = LoopMode::Loop;
    let machine = Machine::new(
        &rig,
        vec![markers(&a, &[(0., "beat")])],
        Default::default(),
        vec![layer(&["a"])],
    )
    .unwrap();
    let mut player = machine.actor();
    assert!(matches!(
        player.scrub(ms(1)),
        Err(AnimationError::StepLimit)
    ));
    assert_eq!(player.time(), Duration::ZERO);
    let frame = player.scrub(Duration::from_nanos(10)).unwrap();
    assert_eq!(frame.events.len(), 11);
    assert_eq!(frame.events[0].time, Duration::ZERO);
}

#[test]
fn graph_and_tree_diagnostics_include_the_broken_reference() {
    for parent in [Some(0), Some(1)] {
        let rig = Rig::new(RuntimeRig {
            nodes: vec![RigNode {
                id: "bone:elbow".into(),
                parent,
                pivot: [0.; 3],
                rotation: [0.; 3],
                display: None,
            }],
        });
        assert!(rig.unwrap_err().to_string().contains("bone:elbow"));
    }
    let rig = rig();
    let a = clip("a", 0.);
    let b = clip("b", 1.);
    for threshold in [0., f64::NAN, -1.] {
        let mut base = layer(&["broken"]);
        base.states.insert(
            "broken".into(),
            State::Blend1D {
                parameter: "speed".into(),
                points: vec![(0., "a".into()), (threshold, "b".into())],
            },
        );
        let result = Machine::new(
            &rig,
            vec![(&a).into(), (&b).into()],
            [("speed".into(), Parameter::Float(0.))].into(),
            vec![base],
        );
        assert!(result.unwrap_err().to_string().contains("state broken"));
    }
}

#[test]
fn simultaneous_blend_markers_respect_layer_order_and_exact_thresholds() {
    let rig = rig();
    let a = clip("a", 0.);
    let b = clip("b", 1.);
    let c = clip("c", 2.);
    let mut lower = layer(&["turn"]);
    lower.states.insert(
        "turn".into(),
        State::Blend1D {
            parameter: "speed".into(),
            points: vec![(0., "b".into()), (1., "a".into())],
        },
    );
    let mut upper = layer(&["c"]);
    upper.name = "add".into();
    upper.mode = LayerMode::Additive;
    let machine = Machine::new(
        &rig,
        vec![
            markers(&a, &[(0.5, "a"), (1., "end_a")]),
            markers(&b, &[(0.5, "b"), (1., "end_b")]),
            markers(&c, &[(0.5, "c"), (1., "end_c")]),
        ],
        [("speed".into(), Parameter::Float(0.5))].into(),
        vec![lower, upper],
    )
    .unwrap();
    let mut player = machine.player();
    assert_eq!(
        labels(&player.scrub(ms(500)).unwrap().events),
        [(500, "b"), (500, "a"), (500, "c")]
    );
    player.set("speed", Parameter::Float(1.)).unwrap();
    assert_eq!(
        labels(&player.scrub(ms(1000)).unwrap().events),
        [(1000, "end_a"), (1000, "end_c")]
    );
}
