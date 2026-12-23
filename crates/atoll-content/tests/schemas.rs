//! Snapshot the complete schema catalog, storing shared definitions only once.
#![allow(clippy::unwrap_used)]

use atoll_content::{SCHEMA_VERSION, schemas};
use serde_json::Value;

fn check_local_references(schema: &Value, value: &Value) {
    match value {
        Value::Array(values) => {
            for child in values {
                check_local_references(schema, child);
            }
        }
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref") {
                let pointer = reference.as_str().unwrap().strip_prefix('#').unwrap();
                assert!(schema.pointer(pointer).is_some(), "unresolved {reference}");
            }
            for child in object.values() {
                check_local_references(schema, child);
            }
        }
        _ => {}
    }
}

#[test]
fn versioned_schemas_match_snapshots_and_resolve_standalone() {
    let exported = schemas();
    let nested = [
        "Entry",
        "Definition",
        "ContentId",
        "Key",
        "AssetHash",
        "AssetRef",
        "Item",
        "Block",
        "Furniture",
        "Rig",
        "Mob",
        "Npc",
        "Sound",
        "Font",
        "Hud",
        "Menu",
        "Scene",
        "SoundEmitter",
    ];
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schemas.json");
    if std::env::var("ATOLL_BLESS_CONTENT").as_deref() == Ok("1") {
        let mut roots = exported.clone();
        roots.retain(|name, _| !nested.contains(name));
        std::fs::write(&path, serde_json::to_string_pretty(&roots).unwrap() + "\n").unwrap();
    }
    let snapshot: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let bodies = &snapshot["ContentSet"]["$defs"];
    assert_eq!(
        exported.len(),
        snapshot.as_object().unwrap().len() + nested.len()
    );
    for name in snapshot.as_object().unwrap().keys() {
        assert_eq!(
            exported[name.as_str()].as_value(),
            &snapshot[name],
            "{name}"
        );
    }
    for (name, schema) in &exported {
        let root = schema.as_value();
        assert_eq!(
            root["$id"],
            format!("urn:atoll:content:v{SCHEMA_VERSION}:{name}")
        );
        assert_eq!(
            root["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        check_local_references(root, root);
    }
    // A standalone payload has the same body as its nested form. Compare
    // both the root and every transitive definition against the shared copy.
    for name in nested {
        let mut root = exported[name].as_value().clone();
        let fields = root.as_object_mut().unwrap();
        fields.remove("$id");
        fields.remove("$schema");
        assert_eq!(fields.remove("title").unwrap(), name);
        if let Some(defs) = fields.remove("$defs") {
            for (key, value) in defs.as_object().unwrap() {
                assert_eq!(value, &bodies[key], "{name}: {key}");
            }
        }
        assert_eq!(root, bodies[name], "{name}");
    }
}
