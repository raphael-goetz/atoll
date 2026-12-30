use std::path::Path;

use atoll_part::{Replacement, check_files};
use serde_json::json;

use super::*;

fn installed() -> ActiveSet {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    ActiveSet::from_folders(1, &[path.canonicalize().unwrap()]).unwrap()
}

#[test]
fn one_decision_feeds_the_next_step_and_proposals_stay_with_the_host() {
    let active = installed();
    assert!(listeners(&active, "atoll.round.confirmed", 2).is_empty());
    assert_eq!(
        listeners(&active, "atoll.round.confirmed", 1),
        ["trail.advance"]
    );
    let order = steps(&active, "trail.advance").unwrap();
    assert_eq!(order, ["trail.quests.qualify", "trail.quests.advance"]);
    let mut called = Vec::new();
    let result = run(&active, "trail.advance", json!({}), |uses, args| {
        called.push(uses.to_owned());
        match uses {
            "trail.quests.qualify" => {
                assert_eq!(args, json!({"event":null}));
                Ok(json!({"eligible":true}))
            }
            "trail.quests.advance" => {
                assert_eq!(args, json!({"event":null, "eligible":true}));
                Ok(Value::Null)
            }
            _ => panic!("unexpected step"),
        }
    })
    .unwrap();
    assert_eq!(called, order);
    assert_eq!(result, json!({"result":null}));
}

#[test]
fn forged_evidence_or_a_wrong_decision_type_never_reaches_the_action() {
    let active = installed();
    let id = "trail.advance";
    for args in [json!({"event":{"proof":"won"}}), json!({"eligible":true})] {
        assert!(run(&active, id, args, |_, _| panic!("untrusted argument")).is_err());
    }
    for result in [
        json!({"eligible":1}),
        json!({"eligible":true, "secret":0}),
        json!({}),
        Value::Null,
    ] {
        let mut calls = 0;
        let error = run(&active, id, json!({}), |_, _| {
            calls += 1;
            Ok(result.clone())
        });
        assert!(error.is_err());
        assert_eq!(calls, 1);
    }
    let failure = run(&active, id, json!({}), |_, _| Err(Error::Exhausted));
    assert!(matches!(failure, Err(Error::Exhausted)));
}

fn replaced() -> ActiveSet {
    let manifest = br#"
format=1
id="demo.network"
version="1.0.0"
host="^1"
rights=["messages.send","clock.schedule"]
provide=[
    {kind="recipe",id="demo.outer",file="outer.json"},
    {kind="recipe",id="demo.inner",file="inner.json"},
    {kind="recipe",id="demo.other",file="other.json"},
    {kind="recipe",id="demo.many",file="many.json"}
]
"#;
    let outer = json!({
        "version":1,"on":{"event":"atoll.clock.wake","version":1},
        "inputs":{"label":"atoll.text"},"outputs":{},
        "steps":[{"id":"send","uses":"atoll.notify"},{"id":"relay","uses":"demo.inner"}],
        "connections":[
            {"id":"before","from":"input.label","to":"relay.text"},
            {"id":"after","from":"relay.result","to":"send.message"}
        ]
    });
    let inner = |message: &str| {
        json!({
            "version":1,"inputs":{"text":"atoll.text"},"outputs":{"result":"atoll.text"},
            "steps":[{"id":"show","uses":"atoll.notify","constants":{"message":message}}],
            "connections":[{"id":"pass","from":"input.text","to":"output.result"}]
        })
    };
    let many = json!({
        "version":1,"inputs":{},"outputs":{},"connections":[],
        "steps":(0..65).map(|i|json!({
            "id":format!("show_{i}"),"uses":"demo.inner","constants":{"text":"again"}
        })).collect::<Vec<_>>()
    });
    let files = BTreeMap::from([
        ("part.toml".into(), manifest.to_vec()),
        ("outer.json".into(), outer.to_string().into_bytes()),
        (
            "inner.json".into(),
            inner("original").to_string().into_bytes(),
        ),
        (
            "other.json".into(),
            inner("replacement").to_string().into_bytes(),
        ),
        ("many.json".into(), many.to_string().into_bytes()),
    ]);
    let choice = Replacement {
        recipe: "demo.outer".into(),
        step: "relay".into(),
        with: "demo.other".into(),
    };
    let checked = check_files(files, &[], &[choice]).unwrap();
    let grants = BTreeMap::from([(checked.manifest.id.clone(), checked.manifest.rights.clone())]);
    ActiveSet::from_checked(1, vec![checked], &grants, |_| None).unwrap()
}

#[test]
fn a_replaced_inner_step_runs_before_its_consumer_even_when_declared_later() {
    let active = replaced();
    let mut messages = Vec::new();
    run(
        &active,
        "demo.outer",
        json!({"label":"final"}),
        |id, args| {
            assert_eq!(id, "atoll.notify");
            messages.push(args);
            Ok(json!({}))
        },
    )
    .unwrap();
    assert_eq!(
        messages,
        [json!({"message":"replacement"}), json!({"message":"final"})]
    );
}

#[test]
fn repeating_a_small_recipe_cannot_bypass_the_whole_delivery_limit() {
    let active = replaced();
    assert!(steps(&active, "demo.many").is_err());
    assert!(
        run(&active, "demo.many", json!({}), |_, _| panic!(
            "oversized plan"
        ))
        .is_err()
    );
    let args = json!({"label":"x".repeat(MAX_WIRED_BYTES / 2)});
    assert!(run(&active, "demo.outer", args, |_, _| panic!("oversized wire")).is_err());
}
