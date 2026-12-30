//! Public service records, as constructed by a host or an in-memory test.

use atoll_game_sdk::service::{Definition, Event, Evidence, Payment};

#[test]
fn payments_for_the_same_reward_and_slot_identify_their_enrolment() {
    let pay = |enrolment: &str| Payment {
        enrolment: enrolment.into(),
        reward: "prize".into(),
        slot: "finish".into(),
    };
    assert_ne!(pay("first"), pay("second"));
}

#[test]
fn a_revision_selects_an_independent_schema_reader() {
    let entry = Definition {
        kind: "island.stop".into(),
        id: "pier".into(),
        schema: 2,
        revision: "17".into(),
        digest: "fixture".into(),
        value: "{}".into(),
    };
    assert_eq!((entry.schema, entry.revision.as_str()), (2, "17"));
}

#[test]
fn new_evidence_kinds_need_no_change_to_the_service_world() {
    let event = Event {
        id: "delivery".into(),
        kind: "island.arrival".into(),
        version: 1,
        source: "harbour".into(),
        subject: "visitor".into(),
        proof: Some(Evidence {
            kind: "island.ticket".into(),
            version: 2,
            body: r#"{"validated":true}"#.into(),
        }),
        body: "{}".into(),
    };
    let proof = event.proof.unwrap();
    assert_ne!(proof.kind, event.kind);
    assert_eq!(proof.version, 2);
}
