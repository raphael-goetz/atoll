//! Box moves reach viewers who can click every tick, and the others on the
//! display cadence, without ever leaving a viewer on an outdated state.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use atoll_model::rig::*;

const FAR_TICKS: u64 = 4;

/// Eight boxes on one bone.
fn boxes() -> Hitboxes {
    let shapes = (0..8)
        .map(|i| HitboxShape {
            min: [f64::from(i) * 0.1, 0., -0.5],
            max: [f64::from(i) * 0.1 + 0.5, 1., 0.5],
            node: Some(0),
        })
        .collect();
    Hitboxes::new(ActorId(1), WorldId(0), 1, shapes).unwrap()
}

/// The bone rises by a tenth of a block per tick.
fn pose(boxes: &mut Hitboxes, tick: u64) -> Vec<Volume> {
    let actor = Affine::trs([0.; 3], [0.; 3], [1.; 3]);
    let bone = Affine::trs([0., tick as f64 * 0.1, 0.], [0.; 3], [1.; 3]);
    boxes.advance(actor, &[bone]).unwrap();
    boxes.volumes()
}

/// Position packets of four ticks for viewers at these distances.
fn packets(distances: &[f64], all_close: bool) -> usize {
    let mut boxes = boxes();
    let mut feed = VolumeFeed::default();
    let mut sent = 0;
    for tick in 0..=2 * FAR_TICKS {
        let volumes = pose(&mut boxes, tick);
        let zone = ClickZone::new(&volumes).unwrap();
        let viewers = (0..)
            .map(ViewerId)
            .zip(distances)
            .map(|(id, z)| (id, all_close || zone.is_close([0., 1.62, -z], 3.)))
            .collect();
        let batches = feed.step(&volumes, tick.is_multiple_of(FAR_TICKS), &viewers);
        // The first round only pairs and settles the groups.
        if tick > FAR_TICKS {
            sent += batches
                .iter()
                .map(|b| b.viewers.len() * b.changes.len())
                .sum::<usize>();
        }
    }
    sent
}

#[test]
fn distant_viewers_cost_a_quarter() {
    let mut distances = vec![3.; 10];
    distances.resize(100, 30.);
    // 100 viewers x 8 boxes = 800 packets per tick when everyone is close.
    assert_eq!(packets(&distances, true), 4 * 800);
    // 10 x 8 every tick and 90 x 8 every fourth tick: 260 per tick.
    assert_eq!(packets(&distances, false), 4 * 260);
}

#[test]
fn close_ends_at_reach_margin_and_approach() {
    let zone = ClickZone::new(&[Volume {
        position: [0., 0., 0.],
        width: 1.,
        height: 2.,
    }])
    .unwrap();
    let edge = 0.5 + 3. + REACH_MARGIN + APPROACH;
    assert!(zone.is_close([0., 1., edge - 0.001], 3.));
    assert!(!zone.is_close([0., 1., edge + 0.001], 3.));
    assert!(ClickZone::new(&[]).is_none());
}

#[test]
fn a_viewer_that_changes_groups_ends_on_the_groups_state() {
    let mut boxes = boxes();
    let mut feed = VolumeFeed::default();
    let mut shown: BTreeMap<ViewerId, Vec<Volume>> = BTreeMap::new();
    for tick in 0..40 {
        // The actor pauses in between, so nothing later hides a missed change.
        let volumes = pose(&mut boxes, if tick % 10 < 5 { tick } else { 0 });
        let due = tick.is_multiple_of(FAR_TICKS);
        let mut viewers = BTreeMap::from([
            (ViewerId(0), true),
            (ViewerId(1), false),
            (ViewerId(2), (tick / 3).is_multiple_of(2)),
            (ViewerId(3), (tick / 7).is_multiple_of(2)),
        ]);
        if tick >= 13 {
            viewers.insert(ViewerId(4), false);
        }
        for batch in feed.step(&volumes, due, &viewers) {
            for viewer in batch.viewers {
                for change in &batch.changes {
                    shown.get_mut(&viewer).unwrap()[change.hitbox] = change.volume;
                }
            }
        }
        for (&viewer, &close) in &viewers {
            let state = shown
                .entry(viewer)
                .or_insert_with(|| feed.current().to_vec());
            if close || due {
                assert_eq!(
                    state.as_slice(),
                    feed.current(),
                    "viewer {viewer:?} at tick {tick}"
                );
                assert!(!volumes[0].differs(&state[0]));
            }
        }
    }
    assert!(feed.step(&[], false, &BTreeMap::new()).is_empty());
    assert!(feed.current().is_empty());
}
