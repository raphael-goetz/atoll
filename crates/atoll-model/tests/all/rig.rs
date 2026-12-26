//! Rig evaluation, visibility, planner and adapter acceptance scenarios.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use atoll_model::{
    AnimationClip, BoneAnimator, Interpolation, Keyframe, LoopMode, RigNode, RuntimeDisplay,
    RuntimeRig, rig::*,
};

const WORLD: WorldId = WorldId(3);
const ACTOR: ActorId = ActorId(7);
const NEAR: ViewerId = ViewerId(1);
const FAR: ViewerId = ViewerId(2);
const PARTY: PartyId = PartyId(1);

fn manifest() -> RuntimeRig {
    let node = |id: &str, parent, pivot, compensation: Option<f64>| RigNode {
        id: id.into(),
        parent,
        pivot,
        rotation: [0.; 3],
        display: compensation.map(|factor| RuntimeDisplay {
            item_model: format!("fixture:{}", id.replace(':', "/")).parse().unwrap(),
            scale: factor.recip(),
            compensation: factor,
        }),
    };
    RuntimeRig {
        nodes: vec![
            node("bone:joint", None, [0.; 3], None),
            node("bone:arm", Some(0), [16., 0., 0.], Some(2.)),
            node("cube:tip", Some(1), [0., 16., 0.], Some(1.)),
            node("bone:other", None, [0.; 3], Some(1.)),
        ],
    }
}

fn instance() -> RigInstance {
    RigInstance::new(
        ACTOR,
        WORLD,
        Arc::new(Rig::new(manifest()).unwrap()),
        Affine::IDENTITY,
        Audience::Public,
    )
}

fn viewer(id: ViewerId, x: f64) -> Viewer {
    Viewer {
        id,
        player: format!("{:032x}", id.0).parse().unwrap(),
        party: None,
        world: WORLD,
        position: [x, 0., 0.],
    }
}

fn child(node: usize) -> DisplayId {
    DisplayId {
        owner: DisplayOwner::Transient(ACTOR),
        node,
    }
}

fn clip(angle: f64) -> AnimationClip {
    let key = |time| Keyframe {
        time,
        interpolation: Interpolation::Linear,
        data_points: vec![[0., 0., angle * time]],
    };
    let joint = BoneAnimator {
        rotation: vec![key(0.), key(1.)],
        ..Default::default()
    };
    AnimationClip {
        name: "test".into(),
        length: 1.,
        loop_mode: LoopMode::Hold,
        override_previous: false,
        blend_weight: 1.,
        start_delay: 0.,
        loop_delay: 0.,
        animators: [("joint".into(), joint)].into(),
    }
}

#[test]
fn parent_first_rest_then_local_rotation_and_display_only_compensation() {
    let mut source = manifest();
    source.nodes[0].rotation = [0., 0., 90.];
    source.nodes[0].pivot = [16., 0., 0.];
    source.nodes[1].rotation = [90., 0., 0.];
    let rig = Rig::new(source).unwrap();
    let mut offsets = [LocalPose::default(); 4];
    offsets[0].position = [0., 8., 0.];
    offsets[1].rotation = [0., 90., 0.];
    let actor = Affine::trs([28_000_000.25, 4., -1.], [0.; 3], [2., 2., 2.]);
    let pose = rig.pose(actor, Motion::Local(&offsets)).unwrap();
    let bones: Vec<_> = pose.worlds().collect();
    assert_eq!(bones[0].translation, [28_000_002.25, 5., -1.]);
    assert_eq!(bones[1].translation, [28_000_002.25, 7., -1.]);
    // Rz(90) Rx(90) Ry(90) sends X to -X, Y to Z and Z to Y.
    assert_eq!(bones[1].linear, [[-2., 0., 0.], [0., 0., 2.], [0., 2., 0.]]);
    assert_eq!(bones[2].translation, [28_000_002.25, 7., 1.]);
    let options = DisplayOptions {
        view_range: 1.5,
        brightness: Some(Brightness { sky: 15, block: 5 }),
    };
    let displays = pose.displays(options).unwrap();
    let [arm, tip, _] = displays.items() else {
        panic!()
    };
    assert_eq!(arm.node, 1);
    assert_eq!(arm.item_model.as_str(), "fixture:bone/arm");
    assert_eq!(arm.anchor, actor.translation);
    assert_eq!(arm.options, options);
    assert_eq!(arm.transform.translation, [2., 3., 0.]);
    assert_eq!(arm.transform.scale, [4.; 3]);
    assert_eq!(tip.transform.translation, [2., 3., 2.]);
    assert_eq!(tip.transform.scale, [2.; 3]);
}

#[test]
fn snapshot_diff_only_includes_changed_displays_and_is_reversible() {
    let rig = Rig::new(manifest()).unwrap();
    let pose = |motion| {
        rig.pose(Affine::IDENTITY, motion)
            .unwrap()
            .displays(DisplayOptions::default())
            .unwrap()
    };
    let old = pose(Motion::Rest);
    let mut offsets = [LocalPose::default(); 4];
    offsets[2].position[2] = 8.;
    let new = pose(Motion::Local(&offsets));
    let window = InterpolationWindow {
        duration: 3,
        start_delta: 1,
    };
    assert!(old.diff(&old, window).is_empty());
    assert_eq!(
        old.diff(&new, window),
        [DisplayChange::Update {
            display: new.items()[1].clone(),
            interpolation: window,
        }]
    );
    let empty = DisplayPose::default();
    assert_eq!(empty.diff(&old, window).len(), 3);
    assert_eq!(
        old.diff(&empty, window),
        [1, 2, 3].map(DisplayChange::Remove)
    );
}

#[test]
fn malformed_graph_motion_and_metadata_are_rejected() {
    let mut source = manifest();
    source.nodes[1].parent = Some(2);
    assert!(Rig::new(source).is_err());
    let mut source = manifest();
    source.nodes[1].display.as_mut().unwrap().compensation = 1.;
    assert!(Rig::new(source).is_err());
    let rig = Rig::new(manifest()).unwrap();
    assert!(rig.pose(Affine::IDENTITY, Motion::Local(&[])).is_err());
    let mut clip = clip(45.);
    clip.animators
        .insert("missing".into(), BoneAnimator::default());
    let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
    assert!(
        rig.pose(Affine::IDENTITY, Motion::Clip(&sampler, 0.))
            .is_err()
    );
    let pose = rig.pose(Affine::IDENTITY, Motion::Rest).unwrap();
    assert!(
        pose.displays(DisplayOptions {
            view_range: 1.,
            brightness: Some(Brightness { sky: 16, block: 0 })
        })
        .is_err()
    );
}

#[test]
fn cosmetic_sampling_checks_valid_ranges_audience_and_readiness() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    index.insert(viewer(NEAR, 1.)).unwrap();
    assert!(actor.has_viewer(&index, |_| true));
    assert!(!actor.has_viewer(&index, |_| false));
    actor.audience = Audience::Player(viewer(FAR, 1.).player);
    assert!(!actor.has_viewer(&index, |_| true));
    actor.audience = Audience::Public;
    for radius in [-64., f64::NAN, f64::INFINITY, f64::MAX] {
        actor.tracking.range = radius;
        assert!(actor.tracking.validate().is_err());
        assert!(!actor.has_viewer(&index, |_| true));
    }
}

#[test]
fn distance_tiers_use_their_own_baselines_and_share_one_current_pose() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    for (id, x) in [(NEAR, 1.), (FAR, -32.5), (ViewerId(3), 2.)] {
        index.insert(viewer(id, x)).unwrap();
    }
    let mut adapter = MemoryAdapter::default();
    let initial = actor
        .plan(0, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap();
    assert_eq!(initial.batches.len(), 1);
    assert_eq!(initial.batches[0].viewers.len(), 3);
    assert_eq!(initial.batches[0].changes.len(), 3);
    initial.apply(&mut adapter).unwrap();
    assert_eq!(adapter.drain_events().len(), 9);
    actor.transform.translation[1] = 1.;
    for tick in 1..=4 {
        let plan = actor
            .plan(tick, Motion::Rest, &index, Relevance::Cosmetic)
            .unwrap();
        plan.apply(&mut adapter).unwrap();
        let viewers = &plan.batches;
        match tick {
            1 => assert_eq!(viewers[0].viewers, [NEAR, ViewerId(3)]),
            4 => assert_eq!(viewers[0].viewers, [FAR]),
            _ => assert!(viewers.is_empty()),
        }
        let (near, window) = adapter.get(NEAR, child(1)).unwrap();
        assert_eq!(near.anchor[1], 1.);
        assert_eq!(
            *window,
            InterpolationWindow {
                duration: 1,
                start_delta: 0
            }
        );
        let (far, window) = adapter.get(FAR, child(1)).unwrap();
        assert_eq!(far.anchor[1], if tick == 4 { 1. } else { 0. });
        assert_eq!(window.duration, if tick == 4 { 4 } else { 0 });
    }
    // Move from far to near and update immediately, even though just sampled.
    index.insert(viewer(FAR, -0.5)).unwrap();
    actor.transform.translation[1] = 2.;
    let plan = actor
        .plan(5, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap();
    assert_eq!(plan.batches.len(), 1);
    assert_eq!(plan.batches[0].viewers.len(), 3);
}

/// An actor of clickable boxes alone has viewers, and nothing to show them.
#[test]
fn an_actor_without_displays_pairs_only_if_it_is_clickable() {
    let mut index = ViewerIndex::default();
    index.insert(viewer(NEAR, 0.)).unwrap();
    let mut bare = manifest();
    bare.nodes.iter_mut().for_each(|node| node.display = None);
    let rig = Arc::new(Rig::new(bare).unwrap());
    let mut actor = RigInstance::new(ACTOR, WORLD, rig, Affine::IDENTITY, Audience::Public);
    for clickable in [false, true] {
        actor.clickable = clickable;
        assert_eq!(actor.has_viewer(&index, |_| true), clickable);
        let plan = actor
            .plan(
                10 + u64::from(clickable),
                Motion::Rest,
                &index,
                Relevance::Cosmetic,
            )
            .unwrap();
        assert_eq!(plan.visuals.is_some(), clickable);
        assert!(plan.batches.is_empty());
    }
}

#[test]
fn late_join_leave_reenter_and_reload_always_pair_with_the_current_pose() {
    let mut actor = instance();
    let clip = clip(-360.);
    let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
    let mut index = ViewerIndex::default();
    let mut adapter = MemoryAdapter::default();
    index.insert(viewer(NEAR, 0.)).unwrap();
    let motion = |time| Motion::Clip(&sampler, time);
    let plan = actor
        .plan(10, motion(0.25), &index, Relevance::Cosmetic)
        .unwrap();
    plan.apply(&mut adapter).unwrap();
    plan.apply(&mut adapter).unwrap();
    let (arm, window) = adapter.get(NEAR, child(1)).unwrap();
    assert_eq!(arm.transform.translation, [0., -1., 0.]);
    assert_eq!(window.duration, 0);
    adapter
        .interact(NEAR, child(2), Interaction::Attack)
        .unwrap();
    assert_eq!(
        adapter.drain_events(),
        [
            DisplayEvent::Paired(NEAR, child(1)),
            DisplayEvent::Paired(NEAR, child(2)),
            DisplayEvent::Paired(NEAR, child(3)),
            DisplayEvent::Interaction(NEAR, child(2), Interaction::Attack)
        ]
    );
    index.insert(viewer(NEAR, 64.01)).unwrap();
    let leave = actor
        .plan(11, motion(0.5), &index, Relevance::Cosmetic)
        .unwrap();
    assert!(leave.visuals.is_none());
    leave.apply(&mut adapter).unwrap();
    assert_eq!(
        adapter.drain_events(),
        [1, 2, 3].map(|i| DisplayEvent::Removed(NEAR, child(i)))
    );
    assert_eq!(
        adapter.interact(NEAR, child(2), Interaction::Use),
        Err(NotPaired)
    );
    index.insert(viewer(NEAR, 64.)).unwrap();
    actor
        .plan(12, motion(0.75), &index, Relevance::Cosmetic)
        .unwrap()
        .apply(&mut adapter)
        .unwrap();
    assert_eq!(
        adapter.get(NEAR, child(1)).unwrap().0.transform.translation,
        [0., 1., 0.]
    );
    actor.clear().apply(&mut adapter).unwrap();
    assert!(actor.clear().batches.is_empty());
    assert!(adapter.get(NEAR, child(1)).is_none());
    let joined = actor
        .plan(0, motion(1.), &index, Relevance::Cosmetic)
        .unwrap();
    assert!(
        joined.batches[0]
            .changes
            .iter()
            .all(|c| matches!(c, DisplayChange::Spawn(_)))
    );
}

#[test]
fn audience_membership_readiness_disconnect_and_other_world_are_isolated() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    let mut a = viewer(NEAR, -20.);
    let mut b = viewer(FAR, -20.);
    let other_world = Viewer {
        world: WorldId(4),
        ..viewer(ViewerId(3), -20.)
    };
    index.insert(a).unwrap();
    index.insert(b).unwrap();
    index.insert(other_world).unwrap();
    let mut adapter = MemoryAdapter::default();
    actor.audience = Audience::Player(a.player);
    actor
        .plan(0, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap()
        .apply(&mut adapter)
        .unwrap();
    assert!(adapter.get(NEAR, child(1)).is_some());
    assert!(adapter.get(FAR, child(1)).is_none());
    actor.audience = Audience::Party(PARTY);
    b.party = Some(PARTY);
    index.insert(b).unwrap();
    actor
        .plan(1, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap()
        .apply(&mut adapter)
        .unwrap();
    assert!(adapter.get(NEAR, child(1)).is_none());
    assert!(adapter.get(FAR, child(1)).is_some());
    a.party = Some(PARTY);
    index.insert(a).unwrap();
    actor
        .plan_for(2, Motion::Rest, &index, Relevance::Cosmetic, |v| {
            v.id != FAR
        })
        .unwrap()
        .apply(&mut adapter)
        .unwrap();
    assert!(adapter.get(NEAR, child(1)).is_some());
    assert!(adapter.get(FAR, child(1)).is_none());
    actor.audience = Audience::Public;
    index.remove(NEAR);
    b.world = WorldId(4);
    index.insert(b).unwrap();
    let plan = actor
        .plan(3, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap();
    assert!(plan.visuals.is_none());
    plan.apply(&mut adapter).unwrap();
    for id in [NEAR, FAR, other_world.id] {
        assert!(adapter.get(id, child(1)).is_none());
    }
}

#[test]
fn no_cosmetic_work_between_samples_but_gameplay_stays_exact_even_when_hidden() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    for i in 100..3100 {
        index
            .insert(viewer(ViewerId(i), 200. + i as f64 * 16.))
            .unwrap();
    }
    let clip = clip(360.);
    let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
    let motion = |time| Motion::Clip(&sampler, time);
    let hidden = actor
        .plan(0, motion(0.), &index, Relevance::Cosmetic)
        .unwrap();
    assert!(hidden.batches.is_empty() && hidden.visuals.is_none() && hidden.hitboxes.is_none());
    let exact = actor
        .plan(1, motion(0.25), &index, Relevance::Hitboxes)
        .unwrap();
    assert!(exact.visuals.is_none());
    assert_eq!(exact.hitboxes.unwrap()[1].translation, [0., 1., 0.]);
    index.insert(viewer(FAR, 32.)).unwrap();
    let spawn = actor
        .plan(2, motion(0.5), &index, Relevance::Hitboxes)
        .unwrap();
    assert_eq!(spawn.batches[0].viewers, [FAR]);
    let exact = actor
        .plan(3, motion(0.55), &index, Relevance::Hitboxes)
        .unwrap();
    assert!(exact.visuals.is_none() && exact.batches.is_empty());
    let arm = exact.hitboxes.unwrap()[1];
    assert!(arm.translation[1] < -0.30);
    assert!(
        actor
            .plan(4, motion(0.60), &index, Relevance::Cosmetic)
            .unwrap()
            .visuals
            .is_none()
    );
}

#[test]
fn distant_turn_is_subdivided_and_discontinuous_parents_snap_only_their_branch() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    index.insert(viewer(FAR, 30.)).unwrap();
    let mut clip = clip(-1800.);
    let key = |time, x, interpolation| Keyframe {
        time,
        interpolation,
        data_points: vec![[x, 0., 0.]],
    };
    clip.animators.get_mut("joint").unwrap().position = vec![
        key(0., 0., Interpolation::Step),
        key(0.1, 16., Interpolation::Linear),
    ];
    clip.animators.insert(
        "other".into(),
        BoneAnimator {
            position: vec![
                key(0., 0., Interpolation::Linear),
                key(1., 16., Interpolation::Linear),
            ],
            ..Default::default()
        },
    );
    let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
    let mut adapter = MemoryAdapter::default();
    for tick in 0..=4 {
        let plan = actor
            .plan(
                tick,
                Motion::Clip(&sampler, tick as f64 / 20.),
                &index,
                Relevance::Cosmetic,
            )
            .unwrap();
        plan.apply(&mut adapter).unwrap();
        assert_eq!(plan.batches[0].changes.len(), 3);
        if tick == 1 {
            assert_eq!(
                adapter.get(FAR, child(1)).unwrap().0.transform.translation,
                [0., -1., 0.]
            );
        }
        if tick > 0 {
            for i in [1, 2, 3] {
                let window = adapter.get(FAR, child(i)).unwrap().1;
                assert_eq!(window.duration, if tick == 2 && i != 3 { 0 } else { 1 });
                assert_eq!(window.start_delta, 0);
            }
        }
    }
}

#[test]
fn slowing_clip_and_manual_turns_keep_intermediate_samples_at_distance() {
    let mut index = ViewerIndex::default();
    index.insert(viewer(FAR, 32.)).unwrap();
    let mut actor = instance();
    let clip = clip(360.);
    let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
    let mut sent_at = vec![];
    for (tick, time) in [0., 0.20, 0.35, 0.45, 0.55].into_iter().enumerate() {
        let plan = actor
            .plan(
                tick as u64,
                Motion::Clip(&sampler, time),
                &index,
                Relevance::Cosmetic,
            )
            .unwrap();
        if !plan.batches.is_empty() {
            sent_at.push(tick);
        }
    }
    assert_eq!(sent_at, [0, 2]);
    // Sampling only the endpoints would collapse a full turn into no change.
    let mut actor = instance();
    let mut locals = [LocalPose::default(); 4];
    for tick in 0..=4 {
        locals[0].rotation[2] = -90. * tick as f64;
        let plan = actor
            .plan(tick, Motion::Local(&locals), &index, Relevance::Cosmetic)
            .unwrap();
        assert_eq!(plan.batches[0].changes.len(), if tick == 0 { 3 } else { 2 });
    }
}

#[test]
fn far_viewer_snaps_at_a_two_sided_key_before_the_next_scheduled_update() {
    let mut index = ViewerIndex::default();
    index.insert(viewer(FAR, 32.)).unwrap();
    let mut actor = instance();
    let mut clip = clip(0.);
    clip.animators
        .get_mut("joint")
        .unwrap()
        .position
        .push(Keyframe {
            time: 0.05,
            interpolation: Interpolation::Linear,
            data_points: vec![[0.; 3], [16., 0., 0.]],
        });
    let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
    let mut adapter = MemoryAdapter::default();
    for tick in 0..=1 {
        actor
            .plan(
                tick,
                Motion::Clip(&sampler, tick as f64 / 20.),
                &index,
                Relevance::Cosmetic,
            )
            .unwrap()
            .apply(&mut adapter)
            .unwrap();
    }
    let (arm, window) = adapter.get(FAR, child(1)).unwrap();
    assert_eq!(arm.transform.translation, [2., 0., 0.]);
    assert_eq!(window.duration, 0);
}

#[test]
fn external_child_loss_resets_only_that_pairing_and_keeps_persistent_displays() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    index.insert(viewer(NEAR, 1.)).unwrap();
    index.insert(viewer(FAR, 1.)).unwrap();
    let mut adapter = MemoryAdapter::default();
    let initial = actor
        .plan(0, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap();
    initial.apply(&mut adapter).unwrap();
    let persistent = DisplayId {
        owner: DisplayOwner::Persistent(ACTOR.0),
        node: 1,
    };
    adapter
        .spawn(NEAR, persistent.owner, &initial.visuals.unwrap().items()[0])
        .unwrap();
    adapter.drain_events();
    adapter.remove(NEAR, child(2)).unwrap();
    assert_eq!(
        adapter.drain_events(),
        [DisplayEvent::Removed(NEAR, child(2))]
    );
    actor.unpair(NEAR).apply(&mut adapter).unwrap();
    assert!(actor.unpair(NEAR).batches.is_empty());
    assert!(adapter.get(NEAR, child(1)).is_none());
    assert!(adapter.get(FAR, child(1)).is_some());
    let repaired = actor
        .plan(1, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap();
    assert_eq!(repaired.batches.len(), 1);
    assert_eq!(repaired.batches[0].viewers, [NEAR]);
    assert_eq!(repaired.batches[0].changes.len(), 3);
    repaired.apply(&mut adapter).unwrap();
    actor.clear().apply(&mut adapter).unwrap();
    assert!(adapter.get(NEAR, persistent).is_some());
}

#[test]
fn errors_do_not_advance_the_tick_or_drop_previous_baselines() {
    let mut actor = instance();
    let mut index = ViewerIndex::default();
    index.insert(viewer(NEAR, 1.)).unwrap();
    let mut adapter = MemoryAdapter::default();
    actor
        .plan(0, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap()
        .apply(&mut adapter)
        .unwrap();
    actor.options.view_range = f32::NAN;
    assert!(
        actor
            .plan(1, Motion::Rest, &index, Relevance::Cosmetic)
            .is_err()
    );
    actor.options.view_range = 1.;
    let plan = actor
        .plan(1, Motion::Rest, &index, Relevance::Cosmetic)
        .unwrap();
    assert!(plan.batches.is_empty());
    assert!(
        actor
            .plan(1, Motion::Rest, &index, Relevance::Cosmetic)
            .is_err()
    );
    actor.clear().apply(&mut adapter).unwrap();
    assert!(adapter.get(NEAR, child(1)).is_none());
}

#[test]
fn actor_rotation_alone_cannot_disappear_between_distant_samples() {
    let mut index = ViewerIndex::default();
    index.insert(viewer(FAR, 32.)).unwrap();
    let mut actor = instance();
    let mut adapter = MemoryAdapter::default();
    let path = [[1., 0.], [0., -1.], [-1., 0.], [0., 1.], [1., 0.]];
    for (tick, [x, y]) in path.into_iter().enumerate() {
        actor.transform = Affine::trs([0.; 3], [0., 0., -90. * tick as f64], [1.; 3]);
        actor
            .plan(tick as u64, Motion::Rest, &index, Relevance::Cosmetic)
            .unwrap()
            .apply(&mut adapter)
            .unwrap();
        assert_eq!(
            adapter.get(FAR, child(1)).unwrap().0.transform.translation,
            [x, y, 0.]
        );
    }
    actor.transform = Affine::trs([0.; 3], [0., 0., -365.], [1.; 3]);
    assert!(
        actor
            .plan(5, Motion::Rest, &index, Relevance::Cosmetic)
            .unwrap()
            .visuals
            .is_none()
    );
}
