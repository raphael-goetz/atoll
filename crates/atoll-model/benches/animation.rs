//! Steady-state playback through world-pose composition. Viewer planning and
//! packet delivery are outside the measured interval.

use std::{
    error::Error,
    hint::black_box,
    time::{Duration, Instant},
};

use atoll_model::{
    AnimationClip, BoneAnimator, Interpolation, Keyframe, LoopMode, RigNode, RuntimeRig,
    animation::{Clip, Controller, Layer, LayerMode, Machine, State},
    rig::{Affine, Easing, Rig},
};

const ACTORS: usize = 100;
const BONES: usize = 12;
const WARMUP: usize = 100;
const SAMPLES: usize = 1_000;

fn cycle(name: &str, length: f64, amplitude: f64) -> AnimationClip {
    let animators = (0..BONES)
        .map(|i| {
            let angle = amplitude * if i % 2 == 0 { 1. } else { -1. };
            let key = |time, z| Keyframe {
                time,
                interpolation: Interpolation::CatmullRom,
                data_points: vec![[0., 0., z]],
            };
            let track = BoneAnimator {
                rotation: vec![
                    key(0., -angle),
                    key(length / 2., angle),
                    key(length, -angle),
                ],
                ..BoneAnimator::default()
            };
            (i.to_string(), track)
        })
        .collect();
    AnimationClip {
        name: name.into(),
        length,
        loop_mode: LoopMode::Loop,
        override_previous: false,
        blend_weight: 1.,
        start_delay: 0.,
        loop_delay: 0.,
        animators,
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    // A trunk with a jointed upper and lower branch. Nodes 1, 2 and 3
    // form the controlled limb, with two half-block segments.
    let nodes = (0..BONES)
        .map(|i| RigNode {
            id: format!("bone:{i}"),
            parent: if i == 6 { Some(0) } else { i.checked_sub(1) },
            pivot: if i == 0 { [0.; 3] } else { [8., 0., 0.] },
            rotation: [0.; 3],
            display: None,
        })
        .collect();
    let rig = Rig::new(RuntimeRig { nodes })?;
    let walk = cycle("walk", 1., 12.);
    let breathe = cycle("breathe", 2., 4.);
    let layer =
        |name: &str| Layer::new(name, name, [(name.into(), State::Clip(name.into()))].into());
    let mut upper = layer("breathe");
    upper.mode = LayerMode::Additive;
    upper.mask = Some((1..6).map(|i| i.to_string()).collect());
    let clips = [&walk, &breathe]
        .map(|source| Clip {
            source,
            easing: Easing::Linear,
            events: vec![],
        })
        .into();
    let machine = Machine::new(&rig, clips, Default::default(), vec![layer("walk"), upper])?;
    let mut actors = Vec::with_capacity(ACTORS);
    for i in 0..ACTORS {
        let mut player = machine.actor();
        player.controllers.push(Controller::TwoBoneIk {
            root: 1,
            joint: 2,
            tip: 3,
            target: [1., 0.25, 0.125],
            pole: [0., 1., 0.],
            max_bend: 160.,
        });
        player.budget = 2;
        // Stagger the actors across one complete walk cycle.
        player.play();
        let _ = player.scrub(Duration::from_millis(10 * i as u64))?;
        actors.push(player);
    }

    let mut times = Vec::with_capacity(SAMPLES);
    for tick in 0..WARMUP + SAMPLES {
        let mut applied = 0;
        let start = Instant::now();
        for player in &mut actors {
            let frame = player.advance(Duration::from_millis(50))?;
            applied += frame.controllers.applied;
            black_box(rig.pose(Affine::IDENTITY, frame.motion())?);
        }
        let elapsed = start.elapsed();
        assert_eq!(applied, ACTORS);
        if tick >= WARMUP {
            times.push(elapsed.as_secs_f64() * 1_000.);
        }
    }
    times.sort_unstable_by(f64::total_cmp);
    let percentile = |p: usize| times[(p * SAMPLES).div_ceil(100) - 1];
    println!(
        "{ACTORS} actors × {BONES} bones, two layers and one IK chain each, {SAMPLES} ticks: \
         mean {:.3} ms/tick, p50 {:.3} ms, p95 {:.3} ms, p99 {:.3} ms",
        times.iter().sum::<f64>() / SAMPLES as f64,
        percentile(50),
        percentile(95),
        percentile(99),
    );
    Ok(())
}
