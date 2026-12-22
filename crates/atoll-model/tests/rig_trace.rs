// Own test program: a `harness = false` [[test]] target that also builds for WASM.
//! Run the same golden trace as a native executable and a browser-target WASM
//! module. A failing assertion traps even when the host ignores exit codes.
#![allow(clippy::unwrap_used)]

use atoll_model::{
    AnimationClip, BoneAnimator,
    Interpolation::{self, CatmullRom, Linear, Step},
    Keyframe, LoopMode, RigNode, RuntimeDisplay, RuntimeRig,
    rig::{Affine, DisplayOptions, Easing, Motion, Rig, Sampler},
};

fn rig() -> Rig {
    let parent = RigNode {
        id: "bone:joint".into(),
        parent: None,
        pivot: [0.; 3],
        rotation: [0.; 3],
        display: None,
    };
    let child = RigNode {
        id: "bone:tip".into(),
        parent: Some(0),
        pivot: [16., 0., 0.],
        rotation: [31., 16., 0.],
        display: Some(RuntimeDisplay {
            item_model: "test:tip".parse().unwrap(),
            scale: 0.5,
            compensation: 2.,
        }),
    };
    Rig::new(RuntimeRig {
        nodes: vec![parent, child],
    })
    .unwrap()
}

fn turn(sign: f64) -> AnimationClip {
    let key = |time, interpolation: Interpolation, z| Keyframe {
        time,
        interpolation,
        data_points: vec![[0., 0., z]],
    };
    let mut jump = key(0.5, Step, 16.);
    jump.data_points.push([0., 0., 32.]);
    let joint = BoneAnimator {
        position: vec![key(0., CatmullRom, 0.), jump, key(1., Linear, 0.)],
        rotation: vec![key(0., Linear, 0.), key(1., Linear, sign * 360.)],
        ..BoneAnimator::default()
    };
    AnimationClip {
        name: "turn".into(),
        length: 1.,
        loop_mode: LoopMode::Hold,
        override_previous: false,
        blend_weight: 1.,
        start_delay: 0.,
        loop_delay: 0.,
        animators: [("joint".into(), joint)].into(),
    }
}

fn main() {
    let rig = rig();
    // The rotated tip under nonuniform actor scale also exercises shear.
    let actor = Affine::trs([40., 5., 3.], [0.; 3], [2., 1., 1.]);
    let mut hash = blake3::Hasher::new();
    for sign in [-1., 1.] {
        let clip = turn(sign);
        for easing in [Easing::Linear, Easing::EaseInOut] {
            let sampler = Sampler::new(&clip, easing).unwrap();
            for time in [0., 0.125, 0.25, 0.49, 0.5, 0.75, 1.] {
                let joint = sampler.sample("joint", time).unwrap();
                let pose = rig.pose(actor, Motion::Clip(&sampler, time)).unwrap();
                if time == 0.25 && easing == Easing::Linear {
                    let tip = pose.worlds().nth(1).unwrap();
                    assert_eq!(tip.translation, [40., 5. + sign, 3.5]);
                }
                if time == 0.5 || time == 0.75 {
                    assert_eq!(joint.position[2], 32.);
                }
                if time == 1. {
                    assert_eq!(joint.rotation[2], sign * 360.);
                    assert_eq!(joint.position[2], 0.);
                }
                for v in joint.rotation.into_iter().chain(joint.position) {
                    hash.update(&v.to_le_bytes());
                }
                for bone in pose.worlds() {
                    for v in bone.linear.into_iter().flatten().chain(bone.translation) {
                        hash.update(&v.to_le_bytes());
                    }
                }
                let displays = pose.displays(DisplayOptions::default()).unwrap();
                assert_eq!(displays.items().len(), 1);
                let t = displays.items()[0].transform;
                for v in t
                    .translation
                    .into_iter()
                    .chain(t.left_rotation)
                    .chain(t.scale)
                    .chain(t.right_rotation)
                {
                    hash.update(&v.to_le_bytes());
                }
            }
        }
    }
    assert_eq!(
        hash.finalize().to_hex().as_str(),
        "43eae60b9472f43de124979a87dfaecda7d539e22718bf517a6fed1e24ad7039"
    );
}
