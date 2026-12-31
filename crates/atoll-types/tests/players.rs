//! Portable player payloads retain the native UUID alongside distinct typed IDs.
#![cfg(test)]

use atoll_types::players::{
    Identity, LinkId, PlayerRef, Session, SessionEpoch, SessionTarget, find_uuid, personal_ids,
};
use schemars::schema_for;
use serde_json::{Value, json};

#[test]
fn a_personal_id_is_found_between_other_names() {
    let ids = [
        "pref_01J00000000000000000000000",
        "epoch_01J00000000000000000000000",
        "link_01J00000000000000000000000",
        "acc_01J00000000000000000000000",
        "tok_01J00000000000000000000000",
        "00000000000040008000000000000001",
    ];
    for id in ids {
        for text in [
            id.to_owned(),
            format!("Grüße, {id}!"),
            format!("harvest_{id}_3"),
            format!("/path/{id}?ok=1"),
        ] {
            assert_eq!(personal_ids(&text).collect::<Vec<_>>(), [id], "{text}");
        }
    }
    assert_eq!(personal_ids(&ids.join("_")).count(), ids.len());
    for text in [
        "op_01J00000000000000000000000",
        "cnt_01J00000000000000000000000",
        "pref_01J0000000000000000000000",
        "pref_",
        "_",
        "ä_ö",
        &"0".repeat(64),
    ] {
        assert_eq!(personal_ids(text).next(), None, "{text}");
    }
    let uuid = "00000000-0000-4000-8000-000000000001";
    assert_eq!(find_uuid(uuid), Some(0));
    assert_eq!(find_uuid(&format!("ä {uuid}")), Some(3));
    assert_eq!(find_uuid(&uuid[1..]), None);
}

#[test]
fn player_and_session_payloads_preserve_types_and_timestamps() {
    let identity = json!({
        "reference":"pref_01J00000000000000000000000",
        "player":"00000000-0000-4000-8000-000000000001",
        "profile":{"name":"Synthetic", "skin":null},
        "links":[{
            "account":{"provider":"test","subject":"fixture"},
            "generation":"link_01J00000000000000000000000",
            "linked_at":"2026-01-01T00:00:00Z",
            "acts":true
        }]
    });
    let parsed: Identity = serde_json::from_value(identity.clone()).unwrap();
    assert_eq!(json!(parsed), identity);
    // A link stored before the field existed never confirmed it.
    let mut older = identity.clone();
    let link = older["links"][0].as_object_mut().unwrap();
    link.remove("acts");
    let older: Identity = serde_json::from_value(older).unwrap();
    assert!(!older.links[0].acts);
    let mut session = json!({
        "epoch":"epoch_01J00000000000000000000000",
        "destination":{
            "proxy":"ins_01J00000000000000000000000",
            "backend":"ins_01J00000000000000000000001",
            "world":"lobby"
        },
        "started_at":"2026-01-01T00:00:00Z",
        "proxy_confirmed_at":"2026-01-01T00:00:00.001Z",
        "backend_confirmed_at":"2026-01-01T00:00:00.002Z",
        "world_confirmed_at":"2026-01-01T00:00:00.003Z",
        "ended_at":null
    });
    let parsed: Session = serde_json::from_value(session.clone()).unwrap();
    assert_eq!(json!(parsed), session);
    let mut target = json!({
        "reference":identity["reference"],
        "epoch":session["epoch"],
        "destination":session["destination"]
    });
    assert!(serde_json::from_value::<SessionTarget>(target.clone()).is_ok());
    target.as_object_mut().unwrap().remove("epoch");
    assert!(serde_json::from_value::<SessionTarget>(target).is_err());
    session["epoch"] = identity["reference"].clone();
    assert!(serde_json::from_value::<Session>(session).is_err());
    assert!(serde_json::from_value::<PlayerRef>(identity["player"].clone()).is_err());
    for (schema, prefix) in [
        (schema_for!(PlayerRef), "^pref_"),
        (schema_for!(LinkId), "^link_"),
        (schema_for!(SessionEpoch), "^epoch_"),
    ] {
        let schema: Value = schema.into();
        assert!(schema["pattern"].as_str().unwrap().starts_with(prefix));
    }
}
