//! A caller supplies values for a step's declared signature.

#![cfg(test)]

use atoll_part::recipe::{Execution, Ports, Recipe, Signature, Step};
use serde_json::{Value, json};

fn issues(recipe: &Recipe, lookup: impl Fn(&str) -> Option<Signature>) -> Vec<String> {
    let mut errors = Vec::new();
    recipe.validate(lookup, &mut |_, reason| errors.push(reason.to_owned()));
    errors
}

fn room_step(name: &str) -> Option<Signature> {
    let (inputs, outputs) = match name {
        "room.key" => (json!({}), json!({"turn": "atoll.number"})),
        "room.count" => (
            json!({"turn": "atoll.number", "required": "atoll.number"}),
            json!({"ready": "atoll.boolean"}),
        ),
        "room.lamps" => (json!({"lit": "atoll.boolean"}), json!({})),
        _ => return None,
    };
    Some(Signature {
        scope: Execution::Match,
        inputs: serde_json::from_value(inputs).unwrap(),
        outputs: serde_json::from_value(outputs).unwrap(),
    })
}

#[test]
fn match_steps_take_types_from_their_implementations() {
    let mut room: Recipe = serde_json::from_value(json!({
        "version": 1, "scope": "match", "settings": "room.rules",
        "inputs": {}, "outputs": {},
        "steps": [
            {"id":"key","uses":"room.key"},
            {"id":"count","uses":"room.count","constants":{"required":3}},
            {"id":"lamps","uses":"room.lamps"}
        ],
        "connections": [
            {"id":"collect","from":"key.turn","to":"count.turn"},
            {"id":"light","from":"count.ready","to":"lamps.lit"}
        ]
    }))
    .unwrap();
    assert!(issues(&room, room_step).is_empty());
    room.connections[1].from = "key.turn".into();
    assert!(
        issues(&room, room_step)
            .iter()
            .any(|e| e.contains("same type"))
    );
    room.connections[1].from = "count.ready".into();
    room.steps[1].constants.insert("turn".into(), json!(2));
    assert!(
        issues(&room, room_step)
            .iter()
            .any(|e| e.contains("one source"))
    );
    room.steps[1].constants.remove("turn");
    room.steps[1].uses = "room.cuont".into();
    assert!(
        issues(&room, room_step)
            .iter()
            .any(|e| e.contains("declared"))
    );
    room.steps[1].uses = "room.count".into();
    room.scope = Execution::Network;
    room.settings = None;
    assert!(issues(&room, room_step).iter().any(|e| e.contains("scope")));
}

#[test]
fn a_step_cannot_declare_its_own_signature() {
    assert!(
        serde_json::from_value::<Step>(json!({
            "id":"key", "uses":"room.key", "inputs":{}, "outputs":{}, "concept":"action"
        }))
        .is_err()
    );
}

#[test]
fn constants_supply_only_named_inputs_and_cannot_create_host_handles() {
    let mut recipe: Recipe = serde_json::from_value(json!({
        "version":1,"inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"call","uses":"demo.action"}]
    }))
    .unwrap();
    assert_eq!(recipe.scope, Execution::Network);
    let valid = |ty: &str, value: Value| {
        let mut candidate = recipe.clone();
        candidate.steps[0].constants.insert("value".into(), value);
        issues(&candidate, |_| {
            Some(Signature {
                scope: Execution::Network,
                inputs: Ports::from([("value".into(), ty.into())]),
                outputs: Ports::new(),
            })
        })
        .is_empty()
    };
    for (ty, value, invalid) in [
        ("atoll.boolean", json!(false), json!(0)),
        ("atoll.number", json!(2.5), json!("2")),
        ("atoll.text", json!("open"), json!([])),
        ("atoll.time", json!(5000), json!(-1)),
        ("atoll.list", json!([1, 2]), json!(false)),
        ("atoll.entry", json!("chair"), json!("")),
    ] {
        assert!(valid(ty, value));
        assert!(!valid(ty, invalid));
    }
    assert!(!valid("atoll.player", json!("player")));
    for ty in ["atoll.delivery", "atoll.proposal"] {
        assert!(!valid(ty, json!({"source":"trusted"})));
    }
    recipe.steps[0].constants.insert("missing".into(), json!(1));
    let errors = issues(&recipe, |_| {
        Some(Signature {
            scope: Execution::Network,
            inputs: Ports::new(),
            outputs: Ports::new(),
        })
    });
    assert!(errors.iter().any(|e| e.contains("declared input")));
}
