//! Public service records, as constructed by a host or an in-memory test.

use atoll_game_sdk::service::{Event, Evidence};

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
