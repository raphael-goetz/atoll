use super::*;
use atoll_game_sdk::service::{Definition, Event, RoundProof};

fn fixture() -> Value {
    read(include_str!("../../tests/lighthouse.json")).unwrap()
}

fn delivery() -> Delivery {
    let demo = fixture();
    let quest = &demo["quest"];
    let pin = |kind: &str, id: &str, value: &Value| Definition {
        kind: kind.into(),
        id: id.into(),
        revision: "3".into(),
        digest: "fixture".into(),
        value: value.to_string(),
    };
    Delivery {
        function: "accept".into(),
        arguments: "{}".into(),
        trigger: Event {
            id: "enrol".into(),
            kind: "atoll.interaction.accepted".into(),
            version: 1,
            subject: "visitor".into(),
            source: "lobby".into(),
            proof: None,
            body: json!({"action":"accept","quest":"beacon"}).to_string(),
        },
        definitions: vec![
            pin("trail.quest", "beacon", quest),
            pin(
                "atoll.reward",
                quest["reward"].as_str().unwrap(),
                &demo["reward"],
            ),
            pin(
                "trail.place",
                quest["steps"][1]["place"].as_str().unwrap(),
                &demo["place"],
            ),
        ],
        state: vec![Snapshot {
            handle: "enrolment".into(),
            kind: "trail.progress".into(),
            schema: 1,
            version: 0,
            value: None,
        }],
    }
}

fn apply(input: &mut Delivery, proposal: &Proposal) {
    let state = &mut input.state[0];
    assert_eq!(proposal.changes.len(), 1);
    let change = &proposal.changes[0];
    assert_eq!(change.handle, state.handle);
    assert_eq!(change.expected, state.version);
    state.value.clone_from(&change.value);
    state.version += 1;
}

fn round() -> Delivery {
    let mut input = delivery();
    let enrol = Quests::handle(input.clone()).unwrap();
    apply(&mut input, &enrol);
    assert!(Quests::handle(input.clone()).unwrap().changes.is_empty());
    input.function = "qualify".into();
    input.trigger = Event {
        id: "round".into(),
        kind: "atoll.round.confirmed".into(),
        version: 1,
        source: "arena".into(),
        subject: "visitor".into(),
        proof: Some(RoundProof {
            instance: "arena".into(),
            generation: 2,
            round: 7,
            release: "pinned".into(),
        }),
        body: json!({"map":fixture()["quest"]["steps"][0]["map"],"outcome":"win"}).to_string(),
    };
    input
}

#[test]
fn one_conditional_payment_proposal_survives_transfer_and_redelivery() {
    let mut input = round();
    input.arguments = Quests::handle(input.clone()).unwrap().output;
    input.function = "advance".into();
    let advance = Quests::handle(input.clone()).unwrap();
    apply(&mut input, &advance);
    input.function = "turn-in".into();
    input.trigger = delivery().trigger;
    input.trigger.id = "return".into();
    let target = &fixture()["quest"]["steps"][1];
    let mut action =
        json!({"quest":"beacon","action":"turn-in","map":target["map"],"place":"wrong"});
    input.trigger.body = action.to_string();
    assert!(Quests::handle(input.clone()).unwrap().changes.is_empty());
    action["place"] = target["place"].clone();
    input.trigger.body = action.to_string();
    let proposal = Quests::handle(input.clone()).unwrap();
    assert_eq!(proposal, Quests::handle(input.clone()).unwrap());
    assert_eq!(proposal.effects.iter().filter(|e| matches!(e,Effect::Pay(p) if p.slot=="completion" && p.reward==fixture()["quest"]["reward"])).count(),1);
    assert!(
        proposal.effects.iter().any(
            |e| matches!(e,Effect::Publish(event) if event.body == r#"{"outcome":"completed"}"#)
        )
    );
    apply(&mut input, &proposal);
    let retry = Quests::handle(input.clone()).unwrap();
    assert!(retry.changes.is_empty() && retry.effects.is_empty());
    input.function = "trail.participation".into();
    let counts = Quests::handle(input).unwrap();
    assert_eq!(read::<Value>(&counts.output).unwrap()["completed"], 1);
    assert!(counts.changes.is_empty() && counts.effects.is_empty());
}

#[test]
fn no_credit_for_missing_proof_loss_wrong_map_or_unpinned_reward() {
    let mut input = round();
    for body in [
        json!({"map":"wrong","outcome":"win"}),
        json!({"map":fixture()["quest"]["steps"][0]["map"],"outcome":"loss"}),
    ] {
        input.trigger.body = body.to_string();
        let decision = Quests::handle(input.clone()).unwrap();
        assert_eq!(read::<Value>(&decision.output).unwrap()["eligible"], false);
    }
    let mut input = round();
    input.trigger.proof = None;
    assert_eq!(
        read::<Value>(&Quests::handle(input.clone()).unwrap().output).unwrap()["eligible"],
        false
    );
    input.function = "advance".into();
    input.arguments = r#"{"eligible":true}"#.into();
    assert!(Quests::handle(input.clone()).unwrap().changes.is_empty());
    input.definitions.retain(|d| d.kind != "atoll.reward");
    assert!(Quests::handle(input).is_err());
}

#[test]
fn reordered_steps_find_the_same_id_and_reused_ids_fail() {
    let order: Value = read(include_str!("../../upgrades/reordered.json")).unwrap();
    let mut input = round();
    let mut quest = fixture()["quest"].clone();
    for layout in ["before", "after"] {
        let steps = order[layout]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| {
                let mut step = if id == "beacon" {
                    fixture()["quest"]["steps"][1].clone()
                } else {
                    fixture()["quest"]["steps"][0].clone()
                };
                step["id"] = id.clone();
                step
            })
            .collect();
        quest["steps"] = Value::Array(steps);
        input.definitions[0].value = quest.to_string();
        input.state[0].value =
            Some(json!({"step":order["current_step"],"status":"active"}).to_string());
        assert_eq!(
            read::<Value>(&Quests::handle(input.clone()).unwrap().output).unwrap()["eligible"],
            true
        );
        input.function = "trail.participation".into();
        let counts: Value = read(&Quests::handle(input.clone()).unwrap().output).unwrap();
        assert_eq!(counts["steps"][0]["step"], order["expected_step"]);
        input.function = "qualify".into();
    }
    quest["steps"][0]["id"] = quest["steps"][1]["id"].clone();
    input.definitions[0].value = quest.to_string();
    assert!(Quests::handle(input).is_err());
}

#[test]
fn leaving_is_distinct_from_waiting_and_cannot_advance() {
    let mut input = round();
    let confirmed = input.trigger.clone();
    let mut waiting = input.state[0].clone();
    waiting.handle = "second-enrolment".into();
    input.function = "abandon".into();
    input.trigger = delivery().trigger;
    input.trigger.id = "leave".into();
    input.trigger.body = json!({"action":"abandon","quest":"beacon"}).to_string();
    let leave = Quests::handle(input.clone()).unwrap();
    apply(&mut input, &leave);
    assert!(Quests::handle(input.clone()).unwrap().changes.is_empty());
    input.trigger = confirmed;
    input.function = "qualify".into();
    let result = Quests::handle(input.clone()).unwrap();
    assert_eq!(read::<Value>(&result.output).unwrap()["eligible"], false);
    input.state.push(waiting);
    input.function = "trail.participation".into();
    let report: Value = read(&Quests::handle(input).unwrap().output).unwrap();
    assert_eq!(report["active"], 1);
    assert_eq!(
        report["steps"],
        json!([{"step":"lighthouse","waiting":1,"abandoned":1}])
    );
}
