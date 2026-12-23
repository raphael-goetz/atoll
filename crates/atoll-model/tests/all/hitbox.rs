//! CT-045: every mismatch of a click is refused, a valid one hits one box.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use atoll_model::{Bone, RigNode, RuntimeRig, rig::*};

const ACTOR: ActorId = ActorId(7);
const WORLD: WorldId = WorldId(3);
const VIEWER: ViewerId = ViewerId(1);

fn cube(z: f64, node: Option<usize>) -> HitboxShape {
    HitboxShape {
        min: [-0.5, -0.5, z],
        max: [0.5, 0.5, z + 1.],
        node,
    }
}

fn at(z: f64) -> Affine {
    Affine::trs([0., 0., z], [0.; 3], [1.; 3])
}

fn paired(shapes: Vec<HitboxShape>) -> Hitboxes {
    let mut boxes = Hitboxes::new(ACTOR, WORLD, 1, shapes).unwrap();
    assert_eq!(boxes.pair(BTreeSet::from([VIEWER])), (vec![VIEWER], vec![]));
    boxes
}

// Yaw 0 looks along positive Z.
fn attempt(sights: &[Sight]) -> Attempt<'_> {
    Attempt {
        viewer: VIEWER,
        actor: ACTOR,
        world: WORLD,
        sights,
        reach: 3.,
        permitted: true,
    }
}

#[test]
fn each_mismatch_has_its_own_refusal() {
    let mut boxes = paired(vec![cube(2., None)]);
    boxes.advance(at(0.), &[]).unwrap();
    let ahead = [Sight::new([0.; 3], 0., 0.).unwrap()];
    let behind = [Sight::new([0.; 3], 180., 0.).unwrap()];
    let valid = attempt(&ahead);
    let hit = Hit {
        hitbox: 0,
        distance: 2.,
        sight: ahead[0],
    };
    assert_eq!(boxes.check(&valid), Ok(hit));
    assert_eq!(hit.ray(), [[0.; 3], [0., 0., 2.]]);
    let cases = [
        (
            Attempt {
                actor: ActorId(8),
                ..valid
            },
            Refusal::Stale,
        ),
        (
            Attempt {
                viewer: ViewerId(2),
                ..valid
            },
            Refusal::Unpaired,
        ),
        (
            Attempt {
                world: WorldId(4),
                ..valid
            },
            Refusal::WrongWorld,
        ),
        (attempt(&behind), Refusal::Missed),
        (attempt(&[]), Refusal::Missed),
        (
            Attempt {
                reach: 0.5,
                ..valid
            },
            Refusal::OutOfReach,
        ),
        (
            Attempt {
                permitted: false,
                ..valid
            },
            Refusal::Forbidden,
        ),
    ];
    for (case, refusal) in cases {
        assert_eq!(boxes.check(&case), Err(refusal));
    }
    assert_eq!(boxes.pair(BTreeSet::new()), (vec![], vec![VIEWER]));
    assert_eq!(boxes.check(&valid), Err(Refusal::Unpaired));
}

#[test]
fn reach_ends_exactly_at_the_margin() {
    let sights = [Sight::new([0.; 3], 0., 0.).unwrap()];
    let mut boxes = paired(vec![cube(0., None)]);
    boxes.advance(at(3. + REACH_MARGIN), &[]).unwrap();
    assert!(boxes.check(&attempt(&sights)).is_ok());
    let mut boxes = paired(vec![cube(0., None)]);
    boxes.advance(at(3. + REACH_MARGIN + 0.001), &[]).unwrap();
    assert_eq!(boxes.check(&attempt(&sights)), Err(Refusal::OutOfReach));
}

#[test]
fn a_pose_counts_until_it_leaves_the_history() {
    let sights = [Sight::new([0.; 3], 0., 0.).unwrap()];
    let mut boxes = paired(vec![cube(0., None)]);
    boxes.advance(at(2.), &[]).unwrap();
    for _ in 1..POSE_HISTORY {
        boxes.advance(at(-50.), &[]).unwrap();
        assert!(boxes.check(&attempt(&sights)).is_ok());
    }
    boxes.advance(at(-50.), &[]).unwrap();
    assert_eq!(boxes.check(&attempt(&sights)), Err(Refusal::Missed));
}

#[test]
fn overlapping_boxes_resolve_to_the_nearest_surface() {
    let sights = [Sight::new([0.; 3], 0., 0.).unwrap()];
    let mut boxes = paired(vec![cube(2.5, None), cube(2., None)]);
    boxes.advance(at(0.), &[]).unwrap();
    assert_eq!(boxes.check(&attempt(&sights)).unwrap().hitbox, 1);
}

#[test]
fn a_bone_box_turns_with_its_bone_and_bad_shapes_are_refused() {
    let sights = [Sight::new([0.; 3], 0., 0.).unwrap()];
    let mut boxes = paired(vec![cube(1., Some(0))]);
    assert!(boxes.follows_bones());
    assert!(boxes.advance(at(0.), &[]).is_err());
    // Turned half around, the box in front of the bone lies towards the eye.
    let bone = Affine::trs([0., 0., 4.], [0., 180., 0.], [1.; 3]);
    boxes.advance(at(0.), &[bone]).unwrap();
    let hit = boxes.check(&attempt(&sights)).unwrap();
    assert!((hit.distance - 2.).abs() < 1e-9);
    let build = |shape| Hitboxes::new(ACTOR, WORLD, 1, vec![shape]);
    assert!(build(cube(0., Some(1))).is_err());
    assert!(build(cube(f64::NAN, None)).is_err());
}

#[test]
fn volumes_enclose_the_turned_box_on_a_square_base() {
    let shape = HitboxShape {
        min: [0., 0., 0.],
        max: [1., 2., 3.],
        node: Some(0),
    };
    let mut boxes = paired(vec![shape]);
    assert!(boxes.volumes().is_empty());
    // A quarter turn sends the long Z edge to X.
    let bone = Affine::trs([10., 64., 10.], [0., 90., 0.], [1.; 3]);
    boxes.advance(at(0.), &[bone]).unwrap();
    let [volume] = boxes.volumes()[..] else {
        panic!("expected one volume")
    };
    assert_eq!((volume.width, volume.height), (3., 2.));
    for (actual, expected) in volume.position.into_iter().zip([11.5, 64., 9.5]) {
        assert!((actual - expected).abs() < 1e-9);
    }
    let mut moved = volume;
    assert!(!moved.differs(&volume));
    moved.position[0] += 0.05;
    assert!(moved.differs(&volume));
}

#[test]
fn authored_bone_names_resolve_or_are_refused() {
    let bone = |uuid: &str, name: &str| Bone {
        uuid: Some(uuid.into()),
        name: name.into(),
        parent: None,
        pivot: [0.; 3],
        rotation: [0.; 3],
        visibility: true,
        export: true,
        cubes: vec![],
        locators: vec![],
    };
    let node = |uuid: &str| RigNode {
        id: format!("bone:{uuid}"),
        parent: None,
        pivot: [0.; 3],
        rotation: [0.; 3],
        display: None,
    };
    let rig = Rig::new(RuntimeRig {
        nodes: ["a", "b", "c"].map(node).into(),
    })
    .unwrap();
    let bones = [bone("a", "body"), bone("b", "head"), bone("c", "body")];
    let resolve = |name: Option<&str>| {
        let source = atoll_content::Hitbox {
            min: [0.; 3],
            max: [1.; 3],
            bone: name.map(str::to_owned),
            damage: 1.,
        };
        HitboxShape::resolve(&source, &rig, &bones).map(|shape| shape.node)
    };
    assert_eq!(resolve(None), Ok(None));
    assert_eq!(resolve(Some("head")), Ok(Some(1)));
    assert_eq!(
        resolve(Some("tail")),
        Err(HitboxError::UnknownBone("tail".into()))
    );
    assert_eq!(
        resolve(Some("body")),
        Err(HitboxError::AmbiguousBone("body".into()))
    );
}

#[test]
fn a_click_and_its_look_count_in_either_order_around_a_boundary() {
    let old = Sight::new([0.; 3], 180., 0.).unwrap();
    let new = Sight::new([0.; 3], 0., 0.).unwrap();
    let mut boxes = paired(vec![cube(2., None)]);
    boxes.advance(at(0.), &[]).unwrap();
    let judge = |aim: &mut Aim, current| {
        aim.judge(Some(current), |sights| boxes.check(&attempt(sights)))
            .map(|result| result.map(|hit| hit.hitbox))
    };

    // Click, boundary, look, boundary.
    let mut aim = Aim::new(old);
    assert_eq!(judge(&mut aim, old), None);
    assert_eq!(judge(&mut aim, new), Some(Ok(0)));
    // Click, look, boundary.
    assert_eq!(judge(&mut Aim::new(old), new), Some(Ok(0)));
    // Look, click, boundary, even if the player looks away right after.
    assert_eq!(judge(&mut Aim::new(new), new), Some(Ok(0)));
    assert_eq!(judge(&mut Aim::new(new), old), Some(Ok(0)));
    // A real miss is refused at the second boundary, not kept again.
    let mut aim = Aim::new(old);
    assert_eq!(judge(&mut aim, old), None);
    assert_eq!(judge(&mut aim, old), Some(Err(Refusal::Missed)));
}

#[test]
fn only_a_miss_or_a_distant_box_waits_for_the_next_boundary() {
    let ahead = Sight::new([0.; 3], 0., 0.).unwrap();
    for refusal in [
        Refusal::Stale,
        Refusal::Unpaired,
        Refusal::WrongWorld,
        Refusal::Forbidden,
    ] {
        let result = Aim::new(ahead).judge(Some(ahead), |_| Err::<(), _>(refusal));
        assert_eq!(result, Some(Err(refusal)));
    }
    for refusal in [Refusal::Missed, Refusal::OutOfReach] {
        let mut aim = Aim::new(ahead);
        let mut judge = || aim.judge(Some(ahead), |_| Err::<(), _>(refusal));
        assert_eq!(judge(), None);
        assert_eq!(judge(), Some(Err(refusal)));
    }
}

#[test]
fn an_old_view_of_a_distant_box_does_not_cost_the_hit() {
    let tail = Sight::new([0.; 3], 0., 0.).unwrap();
    let head = Sight::new([0.; 3], 180., 0.).unwrap();
    let mut boxes = paired(vec![cube(5., None), cube(-3., None)]);
    boxes.advance(at(0.), &[]).unwrap();
    let mut aim = Aim::new(tail);
    let first = aim.judge(Some(tail), |sights| boxes.check(&attempt(sights)));
    assert_eq!(first, None);
    let second = aim.judge(Some(head), |sights| boxes.check(&attempt(sights)));
    assert_eq!(second.unwrap().unwrap().hitbox, 1);
}

#[test]
fn the_runtime_limit_is_the_authored_limit() {
    let build = |count| Hitboxes::new(ACTOR, WORLD, 1, vec![cube(0., None); count]);
    assert!(build(atoll_content::MAX_HITBOXES).is_ok());
    assert!(build(atoll_content::MAX_HITBOXES + 1).is_err());
}
