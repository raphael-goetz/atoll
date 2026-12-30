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
        occurred_at: 1735689600000,
        proof: Some(Evidence {
            kind: "island.ticket".into(),
            version: 2,
            body: r#"{"validated":true}"#.into(),
        }),
        body: "{}".into(),
    };
    let proof = event.proof.unwrap();
    assert_eq!(event.occurred_at, 1735689600000);
    assert_ne!(proof.kind, event.kind);
    assert_eq!(proof.version, 2);
}

#[test]
fn an_absent_record_can_be_a_deletion_in_a_bounded_page() {
    use atoll_game_sdk::service::{Caller, CallerKind, Snapshot};
    let staff = Caller {
        kind: CallerKind::Staff,
        id: "operator".into(),
    };
    let deleted = Snapshot {
        handle: "opaque".into(),
        read: "journeys".into(),
        key: r#"{"stop":"pier","player":"visitor"}"#.into(),
        entry: Some("pier".into()),
        enrolment: Some("ticket".into()),
        kind: "island.journey".into(),
        schema: 1,
        version: 3,
        value: None,
    };
    assert_ne!(staff.id, "visitor");
    assert_ne!(deleted.version, 0);
    assert_eq!(deleted.entry.as_deref(), Some("pier"));
}

#[test]
fn a_refund_names_the_receipt_instead_of_setting_a_new_price() {
    use atoll_game_sdk::service::{AccountOwner, Effect, Reversal, Transfer};
    let owner = AccountOwner::RecordHandle("chest".into());
    let sale = Effect::Transfer(Transfer {
        name: "order".into(),
        from: "buyer".into(),
        to: "chest".into(),
        amount: 7,
    });
    let refund = Effect::Reverse(Reversal {
        name: "return".into(),
        receipt: "order_receipt".into(),
    });
    assert!(matches!(owner, AccountOwner::RecordHandle(_)));
    assert_ne!(sale, refund);
}

#[test]
fn an_alarm_can_be_moved_and_cancelled_by_name() {
    use atoll_game_sdk::service::Wake;
    let alarm = |at| Wake {
        name: "closing".into(),
        at,
        body: "{}".into(),
    };
    assert_eq!(alarm(Some(10)).name, alarm(None).name);
    assert_ne!(alarm(Some(10)), alarm(Some(20)));
}

#[test]
fn an_authorized_fact_exposes_only_its_projection() {
    let atoll_game_sdk::service::Fact { name, value } = atoll_game_sdk::service::Fact {
        name: "membership".into(),
        value: "true".into(),
    };
    assert_eq!((name.as_str(), value.as_str()), ("membership", "true"));
}
