//! Shared schema fragments stay usable by references and form controls.
#![cfg(unix)]

use std::fs;

use atoll_part::{Definition, check};
use serde_json::json;

#[test]
fn shared_list_items_keep_their_picker_and_reorder_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("part.toml"),
        r#"
format = 1
id = "trail.editor"
version = "1.0.0"
host = "^1"
rights = ["content.read"]
[[provide]]
kind = "type"
id = "trail.quest"
file = "quest.json"
[[provide]]
kind = "page"
id = "trail.form"
file = "page.json"
"#,
    )
    .unwrap();
    let mut definition = json!({
        "version": 1,
        "json_schema": {
            "$defs": {
                "text": {"type": "string"},
                "step": {
                    "type": "object",
                    "properties": {
                        "id": {"$ref": "#/$defs/text"},
                        "map": {"$ref": "#/$defs/text"}
                    },
                    "required": ["id", "map"]
                },
                "sequence": {"type": "array", "items": {"$ref": "#/$defs/step"}}
            },
            "type": "object",
            "properties": {"steps": {"$ref": "#/$defs/sequence"}}
        },
        "references": {"/steps/*/map": "atoll.map"}
    });
    let form = json!({
        "version": 1, "title": "Quest", "address": "quest",
        "states": {"loading":"Loading","empty":"No entries","error":"Retry","stale":"Out of date"},
        "reads": {},
        "blocks": [{"id":"edit","label":"Steps","widget":{
            "kind":"form","definition":"trail.quest",
            "fields":[{"path":"/steps","label":"Steps","reorder_by":"id"},
                      {"path":"/steps/*/map","label":"Map","picker":"atoll.map"}]
        }}]
    });
    fs::write(root.join("page.json"), form.to_string()).unwrap();
    let file = root.join("quest.json");
    fs::write(&file, definition.to_string()).unwrap();
    let checked = check(root).unwrap();
    let quest = &checked.documents.definitions["trail.quest"];
    assert_eq!(quest.field("/steps/*/map").unwrap()["type"], "string");
    definition["json_schema"]["$defs"]["step"]["required"] = json!(["map"]);
    fs::write(file, definition.to_string()).unwrap();
    let errors = check(root).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.file == "page.json" && e.message.contains("required permanent"))
    );
}

#[test]
fn a_choice_has_the_fields_of_all_its_shapes() {
    let shape = |kind: &str, field: &str, value: serde_json::Value| {
        json!({
            "type": "object", "required": ["kind"],
            "properties": {"kind": {"const": kind}, field: value}
        })
    };
    let steps = json!([
        shape("play", "map", json!({"type": "string"})),
        shape("visit", "place", json!({"$ref": "#/$defs/place"}))
    ]);
    let definition: Definition = serde_json::from_value(json!({
        "version": 1,
        "json_schema": {
            "$defs": {"place": {"type": "string", "maxLength": 9}},
            "type": "object",
            "properties": {"steps": {"type": "array", "items": {"oneOf": steps}}}
        }
    }))
    .unwrap();
    let field = |path: &str| definition.field(path).cloned();
    assert_eq!(field("/steps/*/map").unwrap()["type"], "string");
    assert_eq!(field("/steps/*/place").unwrap()["maxLength"], 9);
    // The first shape decides where several have the field.
    assert_eq!(field("/steps/*/kind").unwrap()["const"], "play");
    assert!(field("/steps/*/other").is_none() && field("/steps/map").is_none());
}

#[test]
fn local_field_lookup_is_bounded_even_for_cycles() {
    let mut schema = json!({
        "type":"object", "properties":{"id":{"$ref":"#/$defs/0"}},
        "$defs": {"0":{"$ref":"#/$defs/0"}}
    });
    let lookup = |schema: &serde_json::Value| {
        let definition: Definition =
            serde_json::from_value(json!({"version":1,"json_schema":schema})).unwrap();
        definition.field("/id").is_some()
    };
    assert!(!lookup(&schema));
    for n in 0..31 {
        schema["$defs"][n.to_string()] = json!({"$ref":format!("#/$defs/{}", n+1)});
    }
    schema["$defs"]["31"] = json!({"type":"string"});
    assert!(lookup(&schema));
    schema["$defs"]["31"] = json!({"$ref":"#/$defs/32"});
    schema["$defs"]["32"] = json!({"type":"string"});
    assert!(!lookup(&schema));
}
