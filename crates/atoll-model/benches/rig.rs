//! Run `cargo bench -p atoll-model --bench rig` for steady-state planning
//! cost. No engine, serialization or packet delivery is involved.

use std::{error::Error, hint::black_box, sync::Arc, time::Instant};

use atoll_model::{
    AnimationClip, BoneAnimator, Interpolation, Keyframe, LoopMode, RigNode, RuntimeDisplay,
    RuntimeRig,
    rig::{
        ActorId, Affine, Audience, Easing, Motion, Relevance, Rig, RigInstance, Sampler, Viewer,
        ViewerId, ViewerIndex, WorldId,
    },
};

const WORLD: WorldId = WorldId(1);
const WARMUP: usize = 100;
const SAMPLES: usize = 1_000;

fn main() -> Result<(), Box<dyn Error>> {
    let mut nodes = Vec::new();
    for i in 0usize..12 {
        nodes.push(RigNode {
            id: format!("bone:{i}"),
            parent: i.checked_sub(1),
            pivot: [1., 2., 0.],
            rotation: [0.; 3],
            display: Some(RuntimeDisplay {
                item_model: format!("bench:part/{i}").parse()?,
                scale: 1.,
                compensation: 1.,
            }),
        });
    }
    let rig = Arc::new(Rig::new(RuntimeRig { nodes })?);

    // One uninterrupted 90°/s turn at the root moves all twelve displays.
    let length = (WARMUP + SAMPLES) as f64 / 20.;
    let key = |time| Keyframe {
        time,
        interpolation: Interpolation::Linear,
        data_points: vec![[0., 90. * time, 0.]],
    };
    let root = BoneAnimator {
        rotation: vec![key(0.), key(length)],
        ..BoneAnimator::default()
    };
    let clip = AnimationClip {
        name: "spin".into(),
        length,
        loop_mode: LoopMode::Hold,
        override_previous: false,
        blend_weight: 1.,
        start_delay: 0.,
        loop_delay: 0.,
        animators: [("0".into(), root)].into(),
    };
    let sampler = Sampler::new(&clip, Easing::Linear)?;
    for near in [50, 25] {
        measure(&rig, &sampler, near)?;
    }
    Ok(())
}

fn measure(rig: &Arc<Rig>, sampler: &Sampler<'_>, near: u64) -> Result<(), Box<dyn Error>> {
    let mut actors: Vec<_> = (0..100)
        .map(|id| {
            let position = [(id % 10) as f64 - 4.5, 0., (id / 10) as f64 - 4.5];
            RigInstance::new(
                ActorId(id),
                WORLD,
                Arc::clone(rig),
                Affine::trs(position, [0.; 3], [1.; 3]),
                Audience::Public,
            )
        })
        .collect();
    let mut viewers = ViewerIndex::default();
    for id in 0..50 {
        viewers.insert(Viewer {
            id: ViewerId(id),
            world: WORLD,
            player: format!("{id:032x}").parse()?,
            party: None,
            position: [if id < near { 0. } else { 40. }, 0., 0.],
        })?;
    }

    let mut times = Vec::with_capacity(SAMPLES);
    let mut total = 0;
    for tick in 0..WARMUP + SAMPLES {
        let motion = Motion::Clip(sampler, tick as f64 / 20.);
        let mut changes = 0;
        let start = Instant::now();
        for actor in &mut actors {
            let plan = black_box(actor.plan(tick as u64, motion, &viewers, Relevance::Cosmetic)?);
            for batch in &plan.batches {
                changes += batch.changes.len() * batch.viewers.len();
            }
        }
        let elapsed = start.elapsed();
        if tick >= WARMUP {
            times.push(elapsed.as_secs_f64() * 1_000.);
            total += changes;
        }
    }
    times.sort_unstable_by(f64::total_cmp);
    let percentile = |p: usize| times[(p * SAMPLES).div_ceil(100) - 1];
    println!(
        "100 actors × 12 displays, {near} near + {} far, {SAMPLES} ticks: \
         mean {:.3} ms, p50 {:.3} ms, p95 {:.3} ms, p99 {:.3} ms, \
         {:.1} planned display changes × viewers/tick",
        50 - near,
        times.iter().sum::<f64>() / SAMPLES as f64,
        percentile(50),
        percentile(95),
        percentile(99),
        total as f64 / SAMPLES as f64,
    );
    Ok(())
}
