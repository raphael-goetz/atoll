// Own test program: a `harness = false` [[test]] target that also builds for WASM.
//! Native and browser-target WASM both run this executable. An assertion
//! failure traps in WASM even if the host ignores exit codes.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use atoll_model::{
    BakeProfile,
    animation::{
        Clip, Condition, Controller, EventPayload, Interrupt, Layer, LayerMode, Machine, Parameter,
        State, TimedEvent, Transition,
    },
    bake, import_bbmodel,
    rig::{Affine, Easing, Rig},
};

const ARM: &[u8] = br#"{
    "meta":{"format_version":"5.0"},
    "resolution":{"width":16,"height":16},
    "elements":[],
    "outliner":[{"uuid":"body","name":"body","children":[
        {"uuid":"arm","name":"arm","rotation":[11,0,13],"children":[
            {"uuid":"elbow","name":"elbow","origin":[16,0,0],"children":[
                {"uuid":"hand","name":"hand","origin":[32,0,0]}
            ]}
        ]}
    ]}],
    "animations":[
        {"name":"left","length":1,"loop":"loop","animators":{"body":{"keyframes":[
            {"time":0,"channel":"rotation","data_points":[{"x":0,"y":0,"z":0}]},
            {"time":1,"channel":"rotation","data_points":[{"x":0,"y":360,"z":0}]}
        ]}}},
        {"name":"right","length":1,"loop":"loop","animators":{"body":{"keyframes":[
            {"time":0,"channel":"rotation","data_points":[{"x":0,"y":0,"z":0}]},
            {"time":1,"channel":"rotation","data_points":[{"x":0,"y":-360,"z":0}]}
        ]}}},
        {"name":"hop","length":1,"loop":"loop","animators":{"body":{"keyframes":[
            {"time":0,"channel":"position","interpolation":"catmullrom","data_points":[{"x":0,"y":0,"z":0}]},
            {"time":0.5,"channel":"position","interpolation":"catmullrom","data_points":[{"x":1,"y":6,"z":0}]},
            {"time":1,"channel":"position","data_points":[{"x":0,"y":0,"z":0}]}
        ]}}},
        {"name":"grip","length":0.5,"loop":"loop","animators":{"hand":{"keyframes":[
            {"time":0,"channel":"scale","interpolation":"step","data_points":[{"x":1,"y":1,"z":1}]},
            {"time":0.25,"channel":"scale","data_points":[{"x":1,"y":0.5,"z":1.5}]}
        ]}}}
    ]
}"#;

fn main() {
    let model = import_bbmodel(ARM, |_| None).unwrap().model;
    let baked = bake(&model, BakeProfile::Java26_4_1).unwrap();
    let rig = Rig::from_baked(&baked, |_| None).unwrap();
    let events = [
        (0.25, EventPayload::Sound("trace:turn".parse().unwrap())),
        (0.5, EventPayload::Particle("trace:dust".parse().unwrap())),
        (0.125, EventPayload::Script("trace:jump".parse().unwrap())),
        (0.25, EventPayload::Sound("trace:grip".parse().unwrap())),
    ];
    let clips = model
        .animations
        .iter()
        .zip(events)
        .map(|(source, (time, payload))| Clip {
            source,
            easing: Easing::EaseInOut,
            events: vec![TimedEvent { time, payload }],
        })
        .collect();
    let turn = State::Blend1D {
        parameter: "bias".into(),
        points: vec![(0., "left".into()), (1., "right".into())],
    };
    let mut body = Layer::new(
        "body",
        "turn",
        [
            ("turn".into(), turn),
            ("hop".into(), State::Clip("hop".into())),
        ]
        .into(),
    );
    body.transitions.push(Transition {
        from: Some("turn".into()),
        to: "hop".into(),
        conditions: vec![Condition::Trigger("jump".into())],
        priority: 1,
        fade: Duration::from_millis(500),
        interrupt: Interrupt::HigherPriority,
    });
    let mut hand = Layer::new(
        "hand",
        "grip",
        [("grip".into(), State::Clip("grip".into()))].into(),
    );
    hand.mode = LayerMode::Additive;
    hand.weight = 0.5;
    hand.mask = Some(vec!["hand".into()]);
    let parameters = [
        ("bias".into(), Parameter::Float(0.25)),
        ("jump".into(), Parameter::Trigger),
    ];
    let machine = Machine::new(&rig, clips, parameters.into(), vec![body, hand]).unwrap();
    let mut player = machine.player();
    player.controllers.push(Controller::TwoBoneIk {
        root: 1,
        joint: 2,
        tip: 3,
        target: [1., 0.875, -0.375],
        pole: [0., 0., 1.],
        max_bend: 145.,
    });
    player.budget = 2;
    player.play();

    let actor = Affine::trs([7., 4., -1.], [3., 37., -12.], [1.; 3]);
    let mut hash = blake3::Hasher::new();
    // Play across a wrap and a fade, skip several cycles, then scrub in
    // both directions. Repeating an exact seek must yield no new event.
    for (i, ms) in [250, 875, 125, 125, 250, 3_125, 2_250, 2_250, 3_500]
        .into_iter()
        .enumerate()
    {
        if i == 1 {
            player.set("bias", Parameter::Float(0.625)).unwrap();
        }
        if i == 2 {
            player.set("jump", Parameter::Trigger).unwrap();
        }
        let time = Duration::from_millis(ms);
        let frame = if i < 6 {
            player.advance(time)
        } else {
            player.scrub(time)
        }
        .unwrap();
        assert_eq!(frame.controllers.applied, 1);
        if i == 0 {
            // Eased quarter time is 1/8. Mix +45 and -45 at 25%.
            assert_eq!(frame.locals[0].rotation[1], 22.5);
        }
        if i == 5 || i == 6 {
            assert!(frame.events.iter().any(|e| e.clip == "hop"));
        }
        if i == 7 {
            assert!(frame.events.is_empty());
        }
        for local in frame.locals {
            for value in local
                .position
                .into_iter()
                .chain(local.rotation)
                .chain(local.scale)
            {
                hash.update(&value.to_le_bytes());
            }
        }
        for bone in rig.pose(actor, frame.motion()).unwrap().worlds() {
            for value in bone.linear.into_iter().flatten().chain(bone.translation) {
                hash.update(&value.to_le_bytes());
            }
        }
        hash.update(&(frame.events.len() as u64).to_le_bytes());
        for event in &frame.events {
            let (kind, id) = match event.payload {
                EventPayload::Sound(id) => (0, id),
                EventPayload::Particle(id) => (1, id),
                EventPayload::Script(id) => (2, id),
            };
            hash.update(&event.time.as_nanos().to_le_bytes());
            hash.update(&[kind]);
            for name in [event.layer, event.state, event.clip, id.as_str()] {
                hash.update(&(name.len() as u64).to_le_bytes());
                hash.update(name.as_bytes());
            }
        }
    }
    assert_eq!(
        hash.finalize().to_hex().as_str(),
        "73c63d2a86e659859439ecea3648102e4ef3e47d966192826739e83378adfddf"
    );
}
