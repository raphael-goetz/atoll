use super::*;
use atoll_game_sdk::service::{Caller, Definition, Evidence};

mod host;

fn fixture() -> Value {
    read(include_str!("../../tests/lighthouse.json")).unwrap()
}

fn delivery() -> Delivery {
    let demo = fixture();
    let quest = &demo["quest"];
    let pin = |kind: &str, id: &str, value: &Value| Definition {
        kind: kind.into(),
        id: id.into(),
        schema: 1,
        revision: "3".into(),
        digest: "fixture".into(),
        value: value.to_string(),
    };
    Delivery {
        caller: Caller {
            kind: CallerKind::Player,
            id: "visitor".into(),
        },
        accounts: vec![],
        facts: vec![],
        function: "accept".into(),
        arguments: "{}".into(),
        next_cursor: None,
        trigger: Event {
            id: "enrol".into(),
            occurred_at: 1700000000000,
            kind: "atoll.interaction.accepted".into(),
            version: 1,
            subject: "visitor".into(),
            source: "lobby".into(),
            proof: None,
            body: json!({"action":"accept","entry":"beacon"}).to_string(),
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
            handle: "progress-record".into(),
            read: "progress".into(),
            key: json!({"quest":"beacon","player":"visitor"}).to_string(),
            entry: Some("beacon".into()),
            enrolment: Some("first-enrolment".into()),
            kind: "trail.progress".into(),
            schema: 1,
            version: 0,
            value: None,
        }],
    }
}

fn overview(mut input: Delivery) -> Delivery {
    input.function = "participation".into();
    input.arguments = json!({"quest":"beacon"}).to_string();
    input
}

#[test]
fn the_list_shows_every_quest_at_the_step_of_this_player() {
    let row = |mut input: Delivery| -> Value {
        input.function = "overview".into();
        input.trigger.kind = "trail.quest_list".into();
        let proposal = Quests::handle(input).unwrap();
        assert!(proposal.changes.is_empty() && proposal.effects.is_empty());
        read(&proposal.output).unwrap()
    };
    let title = "Light the beacon";
    assert_eq!(
        row(delivery()),
        json!({"look":"open","name":title,"done":0,"of":2})
    );
    assert_eq!(
        row(round()),
        json!({"look":"active","name":title,"done":0,"of":2})
    );
    let mut at_beacon = at_beacon();
    assert_eq!(
        row(at_beacon.clone()),
        json!({"look":"ready","name":title,"done":1,"of":2})
    );
    let finish = Quests::handle(at_beacon.clone()).unwrap();
    apply(&mut at_beacon, &finish);
    assert_eq!(
        row(at_beacon),
        json!({"look":"done","name":title,"done":2,"of":2})
    );
    let mut left = round();
    left.function = "abandon".into();
    left.trigger = delivery().trigger;
    left.trigger.id = "leave".into();
    left.trigger.body = json!({"action":"abandon","entry":"beacon"}).to_string();
    let leave = Quests::handle(left.clone()).unwrap();
    apply(&mut left, &leave);
    assert_eq!(row(left)["look"], "");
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
        occurred_at: 1700000100000,
        kind: "atoll.round.confirmed".into(),
        version: 1,
        source: "arena".into(),
        subject: "visitor".into(),
        proof: Some(Evidence {
            kind: "atoll.round.result".into(),
            version: 1,
            body: json!({"game":"race","match":7,"instance":"arena","generation":2,"round":7,"release":"pinned"}).to_string(),
        }),
        body: json!({"map":fixture()["quest"]["steps"][0]["map"],"outcome":"win"}).to_string(),
    };
    input
}

fn at_beacon() -> Delivery {
    let mut input = round();
    input.arguments = Quests::handle(input.clone()).unwrap().output;
    input.function = "advance".into();
    let advance = Quests::handle(input.clone()).unwrap();
    apply(&mut input, &advance);
    input.function = "turn_in".into();
    input.trigger = delivery().trigger;
    input.trigger.id = "return".into();
    input.trigger.occurred_at = 1700000200000;
    let target = &fixture()["quest"]["steps"][1];
    let mut action =
        json!({"entry":"beacon","action":"turn_in","map":target["map"],"place":"wrong"});
    input.trigger.body = action.to_string();
    assert!(Quests::handle(input.clone()).unwrap().changes.is_empty());
    action["place"] = target["place"].clone();
    input.trigger.body = action.to_string();
    input
}

#[test]
fn an_interaction_only_affects_the_named_entry() {
    let mut input = delivery();
    assert_eq!(Quests::handle(input.clone()).unwrap().changes.len(), 1);
    input.trigger.body = json!({"action":"accept","entry":"other"}).to_string();
    assert!(Quests::handle(input).unwrap().changes.is_empty());
}

#[test]
fn another_caller_or_record_cannot_claim_this_reward() {
    let mut input = at_beacon();
    input.caller.id = "another-player".into();
    assert!(Quests::handle(input).unwrap().effects.is_empty());
    let mut input = at_beacon();
    input.state[0].key = json!({"quest":"beacon","player":"another-player"}).to_string();
    assert!(Quests::handle(input).is_err());
}

#[test]
fn payments_name_the_enrolment_even_when_the_reward_is_shared() {
    let mut input = at_beacon();
    for handle in ["first-enrolment", "another-enrolment"] {
        input.state[0].enrolment = Some(handle.into());
        let result = Quests::handle(input.clone()).unwrap();
        let payments: Vec<_> = result
            .effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Pay(payment) => Some(payment),
                _ => None,
            })
            .collect();
        assert_eq!(payments.len(), 1);
        assert_eq!(payments[0].enrolment, handle);
        assert_eq!(payments[0].reward, fixture()["quest"]["reward"]);
        assert_eq!(payments[0].slot, "completion");
    }
    let mut mixed = input.clone();
    mixed.state[0].entry = Some("another-quest".into());
    assert!(Quests::handle(mixed).is_err());
    input.state[0].enrolment = None;
    assert!(Quests::handle(input).is_err());
}

#[test]
fn one_conditional_payment_proposal_survives_transfer_and_redelivery() {
    let mut input = at_beacon();
    let proposal = Quests::handle(input.clone()).unwrap();
    assert_eq!(proposal, Quests::handle(input.clone()).unwrap());
    assert!(
        proposal.effects.iter().any(
            |e| matches!(e,Effect::Publish(event) if event.body == r#"{"outcome":"completed"}"#)
        )
    );
    apply(&mut input, &proposal);
    let retry = Quests::handle(input.clone()).unwrap();
    assert!(retry.changes.is_empty() && retry.effects.is_empty());
    let counts = Quests::handle(overview(input)).unwrap();
    assert_eq!(read::<Value>(&counts.output).unwrap()["completed"], 1);
    assert!(counts.changes.is_empty() && counts.effects.is_empty());
}

#[test]
fn a_new_revision_cannot_silently_change_the_required_schema() {
    let mut input = delivery();
    for pin in &mut input.definitions {
        pin.revision = "42".into();
    }
    assert_eq!(Quests::handle(input.clone()).unwrap().changes.len(), 1);
    for index in 0..input.definitions.len() {
        let mut changed = input.clone();
        changed.definitions[index].schema = 2;
        assert!(Quests::handle(changed).is_err());
    }
}

#[test]
fn a_winning_event_needs_the_expected_evidence_kind_version_and_body() {
    let input = round();
    let valid = input.trigger.proof.as_ref().unwrap();
    for (kind, version, body) in [
        ("other.result", 1, valid.body.as_str()),
        ("atoll.round.result", 2, valid.body.as_str()),
        (
            "atoll.round.result",
            1,
            r#"{"instance":"arena","round":7,"generation":2,"release":"pinned"}"#,
        ),
        (
            "atoll.round.result",
            1,
            r#"{"instance":"arena","release":"pinned"}"#,
        ),
        (
            "atoll.round.result",
            1,
            r#"{"instance":"arena","round":7,"generation":0,"release":"pinned"}"#,
        ),
    ] {
        let mut attempt = input.clone();
        attempt.trigger.proof = Some(Evidence {
            kind: kind.into(),
            version,
            body: body.into(),
        });
        let decision = Quests::handle(attempt.clone()).unwrap();
        assert_eq!(read::<Value>(&decision.output).unwrap()["eligible"], false);
        attempt.function = "advance".into();
        attempt.arguments = r#"{"eligible":true}"#.into();
        assert!(Quests::handle(attempt).unwrap().changes.is_empty());
    }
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
        let counts: Value = read(&Quests::handle(overview(input.clone())).unwrap().output).unwrap();
        assert_eq!(counts["steps"][0]["step"], order["expected_step"]);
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
    waiting.handle = "another-record".into();
    waiting.key = json!({"quest":"beacon","player":"another"}).to_string();
    waiting.enrolment = Some("second-enrolment".into());
    input.function = "abandon".into();
    input.trigger = delivery().trigger;
    input.trigger.id = "leave".into();
    input.trigger.body = json!({"action":"abandon","entry":"beacon"}).to_string();
    let leave = Quests::handle(input.clone()).unwrap();
    apply(&mut input, &leave);
    assert!(Quests::handle(input.clone()).unwrap().changes.is_empty());
    input.trigger = confirmed;
    input.function = "qualify".into();
    let result = Quests::handle(input.clone()).unwrap();
    assert_eq!(read::<Value>(&result.output).unwrap()["eligible"], false);
    input.state.push(waiting);
    let report: Value = read(&Quests::handle(overview(input)).unwrap().output).unwrap();
    assert_eq!(report["active"], 1);
    assert_eq!(
        report["steps"],
        json!([{"step":"lighthouse","waiting":1,"abandoned":1}])
    );
}

#[test]
fn a_reset_lets_a_player_start_over_until_the_reward_is_paid() {
    let reset = |input: &Delivery| {
        let mut input = input.clone();
        input.function = "reset".into();
        input.arguments = json!({"quest":"beacon","player":"visitor"}).to_string();
        input.caller.kind = CallerKind::Staff;
        input.caller.id = "helper".into();
        Quests::handle(input).unwrap()
    };
    let nothing = |proposal: Proposal| {
        assert_eq!(proposal.output, r#"{"reset":false}"#);
        assert!(proposal.changes.is_empty() && proposal.effects.is_empty());
    };
    nothing(reset(&delivery()));
    let mut input = at_beacon();
    let proposal = reset(&input);
    assert_eq!(proposal.output, r#"{"reset":true}"#);
    assert_eq!(proposal.effects, [Effect::Notify("trail.reset".into())]);
    let finish = Quests::handle(input.clone()).unwrap();
    apply(&mut input, &finish);
    nothing(reset(&input));

    let mut again = at_beacon();
    apply(&mut again, &proposal);
    assert!(again.state[0].value.is_none());
    again.function = "accept".into();
    again.trigger = delivery().trigger;
    assert_eq!(Quests::handle(again).unwrap().changes.len(), 1);
}

#[test]
fn participation_rejects_mixed_quests_and_undeclared_records() {
    let mut page = overview(round());
    let mut other = page.state[0].clone();
    other.handle = "another-record".into();
    other.enrolment = Some("another-enrolment".into());
    other.entry = Some("other".into());
    other.key = json!({"quest":"other","player":"visitor"}).to_string();
    page.state.push(other);
    assert!(Quests::handle(page.clone()).is_err());
    page.state[1].entry = Some("beacon".into());
    assert!(Quests::handle(page.clone()).is_err());
    page.state.pop();
    page.state[0].read = "unrelated".into();
    assert!(Quests::handle(page.clone()).is_err());
    page.state.clear();
    page.arguments = "{}".into();
    assert!(Quests::handle(page).is_err());
}

#[test]
fn participation_reports_one_bounded_page_and_passes_on_the_host_cursor() {
    let mut page = overview(round());
    let first = page.state.remove(0);
    let enrolment = |i| Snapshot {
        handle: format!("record-{i}"),
        key: json!({"quest":"beacon","player":format!("player-{i}")}).to_string(),
        enrolment: Some(format!("enrolment-{i}")),
        ..first.clone()
    };
    page.state = (0..PAGE_LIMIT).map(enrolment).collect();
    page.next_cursor = Some("next-page".into());
    let result: Value = read(&Quests::handle(page.clone()).unwrap().output).unwrap();
    assert_eq!(result["active"], PAGE_LIMIT);
    assert_eq!(result["next_cursor"], "next-page");
    page.state.push(enrolment(PAGE_LIMIT));
    assert!(Quests::handle(page.clone()).is_err());
    page.state = vec![enrolment(PAGE_LIMIT)];
    page.arguments = json!({"quest":"beacon","cursor":result["next_cursor"]}).to_string();
    page.next_cursor = None;
    let result: Value = read(&Quests::handle(page).unwrap().output).unwrap();
    assert_eq!(result["active"], 1);
    assert_eq!(result["next_cursor"], Value::Null);
}
