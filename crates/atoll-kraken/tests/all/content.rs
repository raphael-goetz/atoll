//! Schema, payload and reference invariants exercised through the public API.

use atoll_kraken::{ContentKey, FieldHint, Kraken, Schema};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{ContentId, ErrorCode, NetworkId};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn keys_validate_on_parse_and_deserialization() -> TestResult {
    for invalid in [
        "",
        "key",
        ":missing",
        "n:",
        "n:a:b",
        "Hub:item",
        "n:x y",
        "n:/path",
        "n:a//b",
        "n:../path",
        "n:trailing/",
    ] {
        assert!(invalid.parse::<ContentKey>().is_err());
        assert!(serde_json::from_value::<ContentKey>(json!(invalid)).is_err());
    }
    let key: ContentKey = "hub-2:item/a_b.c".parse()?;
    assert_eq!(key.namespace(), "hub-2");
    assert_eq!(serde_json::to_value(key)?, "hub-2:item/a_b.c");
    Ok(())
}

#[test]
fn registration_and_payload_validation_report_paths_without_values() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    for schema in [
        Schema::new("card", 0, json!({})),
        Schema::new("card", 1, json!({"type":"bogus"})),
        Schema::new("card", 1, json!({"$ref":"file:///unavailable.json"})),
        Schema::new("card", 1, json!({"$ref":"#/missing"})),
    ] {
        assert_eq!(
            cms.register_schema(schema).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    let mut schema = Schema::new(
        "card",
        1,
        json!({
            "type":"object", "required":["title"], "additionalProperties": false,
            "properties":{"title":{"$ref":"#/$defs/title"}},
            "$defs":{"title":{"type":"string", "minLength":2}}
        }),
    );
    schema.references.insert("/bad~2".into(), "card".into());
    assert_eq!(
        cms.register_schema(schema.clone()).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    schema.references.clear();
    cms.register_schema(schema)?;
    let key: ContentKey = "hub:title".parse()?;
    for (payload, keyword) in [
        (json!({}), "required"),
        (json!({"title":{"marker":123}}), "type"),
        (json!({"title":"a"}), "minLength"),
    ] {
        let error = cms.create(key.clone(), "card", 1, payload).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], "/title");
        assert_eq!(error.details["keyword"], keyword);
        assert!(!serde_json::to_string(&error)?.contains("marker"));
    }
    assert!(cms.get_by_key(&key, None)?.is_none());
    let saved = cms.create(key, "card", 1, json!({"title":"ok"}))?;
    let error = cms
        .update(saved.id, 1, 1, json!({"title":"ok","extra":0}))
        .unwrap_err();
    assert_eq!(error.details["id"], json!(saved.id));
    assert_eq!(error.details["path"], "/extra");
    assert_eq!(cms.get(saved.id, None)?, Some(saved));
    Ok(())
}

#[test]
fn only_explicit_schema_upgrades_preserve_both_generations() -> TestResult {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let cms = Kraken::new(Store::open(dir.path())?, network);
    let mut v1 = Schema::new("card", 1, json!({"type":"string"}));
    v1.editor.label = "Card".into();
    v1.editor.groups.push("Text".into());
    v1.editor.fields.insert(
        String::new(),
        FieldHint {
            label: "Title".into(),
            group: Some("Text".into()),
            hint: Some("Short title".into()),
        },
    );
    let mut v2 = Schema::new("card", 2, json!({"type":"object", "required":["title"]}));
    v2.migrations.insert(1, "wrap-title".into());
    cms.register_schema(v1.clone())?;
    cms.register_schema(v2.clone())?;
    cms.register_schema(Schema::new("card", 3, json!({})))?;
    let first = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
    let replacement = Schema::new("card", 1, json!(true));
    assert_eq!(
        cms.register_schema(replacement).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        cms.update(first.id, 1, 3, json!({})).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let second = cms.update(first.id, 1, 2, json!({"title":"first"}))?;
    assert_eq!(second.parent, Some(1));
    assert_eq!(
        cms.update(first.id, 2, 1, json!("old")).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    drop(cms);

    let reopened = Kraken::new(Store::open(dir.path())?, network);
    assert_eq!(reopened.schema("card", 1)?, Some(v1));
    assert_eq!(reopened.schema("card", 2)?, Some(v2));
    assert_eq!(reopened.get(first.id, Some(1))?, Some(first));
    assert_eq!(reopened.get(second.id, None)?, Some(second));
    Ok(())
}

#[test]
fn canonical_payloads_share_one_blob_across_saves_and_identities() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    cms.register_schema(Schema::new("menu", 1, json!(true)))?;
    let a: Value = serde_json::from_str(r#"{"z":[2,1.0], "a":{"d":1e0, "b":-0.0}}"#)?;
    let b = json!({"a":{"b":0,"d":1},"z":[2,1]});
    let first = cms.create("hub:a".parse()?, "menu", 1, a)?;
    let second = cms.create("hub:b".parse()?, "menu", 1, b.clone())?;
    let bytes = br#"{"a":{"b":0,"d":1},"z":[2,1]}"#;
    assert_ne!(first.id, second.id);
    assert_eq!(first.payload, b);
    assert_eq!(first.digest, BlobId::digest(bytes));
    assert_eq!(first.digest, second.digest);
    assert_eq!(store.blobs().get(first.digest)?, bytes);
    let changed = cms.update(first.id, 1, 1, json!({"a":{"b":0,"d":1},"z":[1,2]}))?;
    assert_ne!(changed.digest, first.digest);
    assert_eq!(cms.get(first.id, Some(1))?, Some(first));
    Ok(())
}

fn menu() -> Schema {
    let mut schema = Schema::new("menu", 1, json!({"type":"object"}));
    schema.references.insert("/items".into(), "item".into());
    schema
        .references
        .insert("/nested/go~1to".into(), "menu".into());
    schema
}

#[test]
fn declared_references_must_resolve_by_type_and_network_without_cycles() -> TestResult {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let cms = Kraken::new(store.clone(), NetworkId::generate());
    let other = Kraken::new(store, NetworkId::generate());
    cms.register_schema(menu())?;
    cms.register_schema(Schema::new("item", 1, json!({})))?;
    assert!(other.schema("menu", 1)?.is_none());
    other.register_schema(Schema::new("item", 1, json!({})))?;
    let foreign = other.create("hub:item".parse()?, "item", 1, json!({}))?;
    let item = cms.create("hub:item".parse()?, "item", 1, json!({}))?;
    let first = cms.create("hub:a".parse()?, "menu", 1, json!({"untyped":foreign.id}))?;
    assert!(first.dependencies.is_empty());
    for bad in [
        json!("wrong"),
        json!(ContentId::generate()),
        json!(foreign.id),
        json!(first.id),
    ] {
        let error = cms
            .update(first.id, 1, 1, json!({"items":[item.id, bad]}))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], "/items/1");
    }
    let link = |id| json!({"nested":{"go/to":id}});
    // Both pointers resolve to the same ID but require different types.
    let mismatched = json!({"items":[item.id], "nested":{"go/to":item.id}});
    let error = cms.update(first.id, 1, 1, mismatched).unwrap_err();
    assert_eq!(error.details["path"], "/nested/go~1to");
    let second = cms.create("hub:b".parse()?, "menu", 1, link(first.id))?;
    let third = cms.create("hub:c".parse()?, "menu", 1, link(second.id))?;
    for target in [first.id, third.id] {
        let error = cms.update(first.id, 1, 1, link(target)).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], "/nested/go~1to");
    }
    assert_eq!(cms.get(first.id, None)?, Some(first));
    Ok(())
}

#[test]
fn rename_and_retirement_preserve_typed_edges_and_pinned_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    cms.register_schema(menu())?;
    cms.register_schema(Schema::new("item", 1, json!({})))?;
    let item = cms.create("hub:item".parse()?, "item", 1, json!({"name":"stone"}))?;
    let payload = json!({"items":[item.id]});
    let menu = cms.create("hub:menu".parse()?, "menu", 1, payload.clone())?;
    let edge = &menu.dependencies[0];
    assert_eq!(edge.id, item.id);
    assert_eq!(edge.schema, "item");
    assert_eq!(edge.path, "/items/0");
    let renamed = cms.rename(item.id, 1, "game:stone".parse()?)?;
    assert_eq!(cms.get(edge.id, None)?, Some(renamed.clone()));
    let blocked = cms.delete(renamed.id, 2).unwrap_err();
    assert_eq!(blocked.code, ErrorCode::Conflict);
    assert_eq!(blocked.details["path"], "/items/0");
    cms.update(menu.id, 1, 1, json!({"items":[]}))?;
    let retired = cms.delete(renamed.id, 2)?;
    assert!(retired.tombstone);
    assert_eq!(retired.digest, item.digest);
    assert_eq!(cms.get(edge.id, None)?, Some(retired.clone()));
    assert_eq!(cms.get_by_key(&renamed.key, None)?, Some(retired));
    let pin = item.reference();
    assert_eq!(cms.get(pin.id, Some(pin.revision))?, Some(item));
    assert_eq!(cms.get(menu.id, Some(1))?, Some(menu));
    for rejected in [
        cms.update(pin.id, 3, 1, json!({})),
        cms.rename(pin.id, 3, "hub:new".parse()?),
        cms.delete(pin.id, 3),
        cms.create(renamed.key, "item", 1, json!({})),
    ] {
        assert_eq!(rejected.unwrap_err().code, ErrorCode::Conflict);
    }
    let new_edge = cms
        .create("hub:new".parse()?, "menu", 1, payload)
        .unwrap_err();
    assert_eq!(new_edge.code, ErrorCode::InvalidInput);
    Ok(())
}

#[test]
fn collection_retains_old_and_retired_payloads_and_discards_failed_writes() -> TestResult {
    use std::{collections::HashSet, time::Duration};

    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let local = Kraken::new(store.clone(), NetworkId::generate());
    let other = Kraken::new(store.clone(), NetworkId::generate());
    for cms in [&local, &other] {
        cms.register_schema(Schema::new("card", 1, json!({})))?;
    }
    let old = local.create("hub:a".parse()?, "card", 1, json!("first"))?;
    let new = local.update(old.id, 1, 1, json!("second"))?;
    local.update(old.id, 2, 1, json!("second"))?;
    let retired = local.delete(old.id, 3)?;
    assert!(
        local
            .create(old.key.clone(), "card", 1, json!("orphan"))
            .is_err()
    );
    let foreign = other.create(old.key.clone(), "card", 1, json!("foreign"))?;
    let mut roots = local.retained_blobs()?;
    assert_eq!(roots, HashSet::from([old.digest, new.digest]));
    assert_eq!(other.retained_blobs()?, HashSet::from([foreign.digest]));
    roots.extend(other.retained_blobs()?);
    // This isolated store has no in-flight writers or other domains.
    assert_eq!(store.blobs().gc(&roots, Duration::ZERO)?, 1);
    assert_eq!(local.get(old.id, Some(1))?, Some(old));
    assert_eq!(local.get(retired.id, None)?, Some(retired));
    assert_eq!(other.get(foreign.id, None)?, Some(foreign));
    Ok(())
}
