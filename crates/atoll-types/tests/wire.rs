//! Wire compatibility checks independent of a particular transport.

#![allow(clippy::unwrap_used)]

use std::{fmt::Debug, time::Duration};

use atoll_types::*;
use schemars::{JsonSchema, schema_for};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn assert_wire<T>(value: T, expected: Value)
where
    T: Debug + PartialEq + Serialize + DeserializeOwned + JsonSchema,
{
    assert_eq!(serde_json::to_value(&value).unwrap(), expected);
    assert_eq!(serde_json::from_value::<T>(expected).unwrap(), value);
}

#[test]
fn resource_identifiers_are_canonical_strings() {
    macro_rules! check {
        ($ty:ty, $prefix:literal) => {{
            let text = concat!($prefix, "_01J00000000000000000000000");
            let id: $ty = text.parse().unwrap();
            assert_eq!(id.to_string(), text);
            assert_eq!(<$ty>::from_ulid(id.into_ulid()), id);
            assert_wire(id, json!(text));

            let schema = schema_for!($ty);
            assert_eq!(schema.as_value()["type"], "string");
            assert_eq!(
                schema.as_value()["pattern"],
                concat!("^", $prefix, "_[0-7][0-9A-HJKMNP-TV-Z]{25}$")
            );
        }};
    }
    check!(NetworkId, "net");
    check!(NodeId, "nod");
    check!(GroupId, "grp");
    check!(TemplateId, "tpl");
    check!(InstanceId, "ins");
    check!(AccountId, "acc");
    check!(TokenId, "tok");
    check!(OperationId, "op");
    check!(ReleaseId, "rel");
    check!(ContentId, "cnt");
    check!(CaseId, "case");
    check!(TicketId, "tkt");
}

#[test]
fn malformed_and_mismatched_identifiers_are_rejected() {
    for text in [
        "01J00000000000000000000000",
        "ins_01J00000000000000000000000",
    ] {
        assert_eq!(text.parse::<GroupId>(), Err(ParseIdError::WrongPrefix));
        assert!(serde_json::from_value::<GroupId>(json!(text)).is_err());
    }
    for text in [
        "grp_",
        "grp_too_short",
        "grp_01I00000000000000000000000",
        "grp_01j00000000000000000000000",
        "grp_80000000000000000000000000",
        "grp_01J00000000000000000000000\n",
    ] {
        assert_eq!(text.parse::<GroupId>(), Err(ParseIdError::InvalidUlid));
        assert!(serde_json::from_value::<GroupId>(json!(text)).is_err());
    }
    assert!(serde_json::from_value::<GroupId>(json!(1)).is_err());
    let max = GroupId::from_ulid(ulid::Ulid::max());
    assert_wire(max, json!("grp_7ZZZZZZZZZZZZZZZZZZZZZZZZZ"));
}

#[test]
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn minted_ids_round_trip() {
    let id = OperationId::generate();
    assert_eq!(id.to_string().parse::<OperationId>(), Ok(id));
}

#[test]
fn minecraft_identity_uses_a_uuid() {
    let text = "00000000-0000-0000-0000-000000000001";
    let player: PlayerId = text.parse().unwrap();
    assert_eq!(player.0, uuid::Uuid::from_u128(1));
    assert_eq!(player.to_string(), text);
    assert_wire(player, json!(text));
    assert!(
        "grp_01J00000000000000000000000"
            .parse::<PlayerId>()
            .is_err()
    );
    assert!(serde_json::from_value::<PlayerId>(json!("invalid")).is_err());
}

#[test]
fn timestamps_normalize_offsets_and_preserve_fractional_seconds() {
    let text = "2026-01-02T03:04:05.123456789+02:00";
    let utc = "2026-01-02T01:04:05.123456789Z";
    let ts: Timestamp = text.parse().unwrap();
    assert_eq!(
        serde_json::from_value::<Timestamp>(json!(text)).unwrap(),
        ts
    );
    assert_eq!(ts.to_string(), utc);
    assert_wire(ts, json!(utc));
    let delta = Duration::from_nanos(1);
    let next = ts.checked_add(delta).unwrap();
    assert_eq!(next.duration_since(ts), Some(delta));
    assert_eq!(ts.duration_since(next), None);
    assert_eq!(next.checked_sub(delta), Some(ts));
    assert_eq!(ts.checked_add(Duration::MAX), None);
    assert_eq!(ts.checked_sub(Duration::MAX), None);
    let start: Timestamp = "0000-01-01T00:00:00Z".parse().unwrap();
    assert_eq!(start.checked_sub(delta), None);
}

#[test]
fn malformed_and_unrepresentable_timestamps_are_rejected() {
    for text in [
        "invalid",
        "2026-01-02T03:04:05",
        "2026-02-29T00:00:00Z",
        "0000-01-01T00:00:00+01:00",
    ] {
        assert_eq!(text.parse::<Timestamp>(), Err(ParseTimestampError));
        assert!(serde_json::from_value::<Timestamp>(json!(text)).is_err());
    }
}

#[test]
fn every_error_code_has_a_stable_wire_spelling() {
    for (code, spelling) in [
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::Conflict, "conflict"),
        (ErrorCode::InvalidInput, "invalid_input"),
        (ErrorCode::Unauthorized, "unauthorized"),
        (ErrorCode::Forbidden, "forbidden"),
        (ErrorCode::RateLimited, "rate_limited"),
        (ErrorCode::Unavailable, "unavailable"),
        (ErrorCode::Internal, "internal"),
    ] {
        assert_eq!(code.to_string(), spelling);
        assert_wire(code, json!(spelling));
    }
    assert!(serde_json::from_value::<ErrorCode>(json!("unknown")).is_err());
    assert_wire(
        ApiError::new(ErrorCode::Conflict, "Revision changed"),
        json!({"code":"conflict","message":"Revision changed","details":null,"retryable":false}),
    );
    let error = ApiError {
        code: ErrorCode::RateLimited,
        message: "Try later".into(),
        details: json!({"retry_after_seconds": 30}),
        retryable: true,
    };
    assert_wire(
        error,
        json!({"code":"rate_limited","message":"Try later","details":{"retry_after_seconds":30},"retryable":true}),
    );
}

#[test]
fn pagination_preserves_opaque_cursors() {
    let token = "opaque/+==";
    let cursor = Cursor::new(token);
    assert_eq!(cursor.as_str(), token);
    let page = Page {
        items: vec![GroupId::from_ulid(ulid::Ulid::nil())],
        next_cursor: Some(cursor),
    };
    assert_wire(
        page,
        json!({"items":["grp_00000000000000000000000000"],"next_cursor":token}),
    );
    assert_wire(
        Page::<GroupId> {
            items: Vec::new(),
            next_cursor: None,
        },
        json!({"items":[],"next_cursor":null}),
    );
}

#[test]
fn schema_snapshots() {
    let schemas = json!({
        "page": schema_for!(Page<GroupId>),
        "player_id": schema_for!(PlayerId),
        "timestamp": schema_for!(Timestamp),
        "api_error": schema_for!(ApiError),
    });
    let expected: Value = serde_json::from_str(include_str!("schemas.json")).unwrap();
    assert_eq!(schemas, expected);
}
