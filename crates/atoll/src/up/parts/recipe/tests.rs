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
    assert!(listeners(&active, "atoll.round.confirmed", 2, None).is_empty());
    assert_eq!(
        listeners(&active, "atoll.round.confirmed", 1, None),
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
fn a_word_that_two_parts_use_starts_only_what_belongs_to_the_clicked_type() {
    let claim = json!({
        "version":1,"on":{"event":atoll_part::CLICK,"version":1,"word":"claim"},
        "inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"say","uses":"atoll.notify","constants":{"message":"hello"}}]
    });
    let part = |id: &str, own: &str, provide: &str| {
        let manifest = format!(
            r#"
format=1
id="demo.{id}"
version="1.0.0"
host="^1"
rights=["content.read","interactions.read","messages.send"]
{own}
provide=[{{kind="recipe",id="demo.{id}_claim",file="claim.json"}}{provide}]
"#
        );
        BTreeMap::from([
            ("part.toml".to_owned(), manifest.into_bytes()),
            ("claim.json".to_owned(), claim.to_string().into_bytes()),
        ])
    };
    let with_type = |id: &str, ty: &str| {
        let word = format!(r#"words=[{{name="claim",label="Claim it",entry="{ty}"}}]"#);
        let provide = format!(r#",{{kind="type",id="{ty}",file="type.json"}}"#);
        let mut files = part(id, &word, &provide);
        let any = json!({"version":1,"json_schema":{"type":"object"}});
        files.insert("type.json".to_owned(), any.to_string().into_bytes());
        files
    };
    // The party depends on the quests. Nobody knows the gifts.
    let follows = r#"require=[{id="demo.quests",version="^1"}]"#;
    let mut checked = Vec::new();
    for files in [
        with_type("quests", "demo.quest"),
        with_type("gifts", "demo.gift"),
        part("party", follows, ""),
    ] {
        let part = check_files(files, &checked, &[], &BTreeMap::new()).unwrap();
        checked.push(part);
    }
    let grants = checked
        .iter()
        .map(|part| (part.manifest.id.clone(), part.manifest.rights.clone()))
        .collect();
    let active = ActiveSet::from_checked(1, checked, &grants, |_| None).unwrap();

    let started = |entry| listeners(&active, atoll_part::CLICK, 1, Some(("claim", entry)));
    assert_eq!(
        started("demo.quest"),
        ["demo.quests_claim", "demo.party_claim"]
    );
    assert_eq!(started("demo.gift"), ["demo.gifts_claim"]);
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
    let checked = check_files(files, &[], &[choice], &BTreeMap::new()).unwrap();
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

#[test]
fn the_host_binds_entry_and_subject_even_when_the_body_names_others() {
    use atoll_control::settlement::{Caller, Pins, Trigger};
    use atoll_kraken::RevisionRef;
    use atoll_types::{ContentId, NetworkId, ReleaseId};

    let player = PlayerRef::generate();
    let entry = ContentId::generate();
    let mut request = DeliveryRequest {
        network: NetworkId::generate(),
        generation: 1,
        consumer: "garden.score".into(),
        trigger: Trigger {
            id: "round".into(),
            kind: "atoll.round.confirmed".into(),
            version: 1,
            source: "atoll.round".into(),
            occurred_at: 10,
            proof: None,
            body: json!({"winner":PlayerRef::generate(),"season":ContentId::generate(),"outcome":"win"}),
        },
        caller: Caller::Part("atoll.round".into()),
        subject: Some(player),
        pins: Some(Pins {
            release: ReleaseId::generate(),
            root: RevisionRef {
                id: entry,
                revision: 1,
            },
            family: "garden.season".into(),
        }),
        arguments: json!({}),
    };
    let ports = Ports::from([
        ("winner".into(), "atoll.player".into()),
        ("season".into(), "garden.season".into()),
        ("outcome".into(), "atoll.text".into()),
        ("event".into(), "atoll.delivery".into()),
    ]);
    assert_eq!(
        event_fields(&ports, &request).unwrap(),
        json!({"winner":player,"season":entry,"event":null,"outcome":"win"})
    );
    request.subject = None;
    assert!(event_fields(&ports, &request).is_err());
    request.subject = Some(player);
    request.pins = None;
    assert!(event_fields(&ports, &request).is_err());
}
