//! A list reference and a reference to each of its members mean the same thing.
#![cfg(unix)]

use std::fs;

use atoll_part::check;
use serde_json::json;

#[test]
fn one_member_path_and_picker_cover_both_list_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("part.toml"),
        r#"
format = 1
id = "trail.routes"
version = "1.0.0"
host = "^1"
rights = ["content.read"]
[[provide]]
kind = "type"
id = "trail.route"
file = "route.json"
[[provide]]
kind = "page"
id = "trail.form"
file = "form.json"
"#,
    )
    .unwrap();
    let form = json!({
        "version":1, "title":"Route", "address":"route",
        "reads":{},
        "states":{"loading":"Loading","empty":"No routes","error":"Retry","stale":"Out of date"},
        "blocks":[{"id":"route","label":"Route","widget":{
            "kind":"form","definition":"trail.route",
            "fields":[{"path":"/ids","label":"Maps","picker":"atoll.map"}]
        }}]
    });
    fs::write(root.join("form.json"), form.to_string()).unwrap();
    let write = |targets| {
        let data = json!({
            "version": 1,
            "json_schema": {
                "type":"object", "properties":{"ids":{"type":"array","items":{"type":"string"}}}
            },
            "references":targets
        });
        fs::write(
            root.join("route.json"),
            serde_json::to_string_pretty(&data).unwrap(),
        )
        .unwrap();
    };
    for targets in [
        json!({"/ids":"atoll.map"}),
        json!({"/ids/*":"atoll.map"}),
        json!({"/ids":"atoll.map","/ids/*":"atoll.map"}),
    ] {
        write(targets);
        let checked = check(root).unwrap();
        let refs = &checked.documents.definitions["trail.route"].references;
        assert_eq!(refs.len(), 1);
        assert_eq!(refs["/ids/*"], "atoll.map");
    }
    for name in ["atoll.missing", "kraken.entry.get", "atoll.text"] {
        write(json!({"/ids":name}));
        let errors = check(root).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.file == "route.json" && e.line > 1 && e.message.contains(name))
        );
    }
    write(json!({"/ids":"atoll.map","/ids/*":"atoll.reward"}));
    let errors = check(root).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.file == "route.json" && e.line > 1 && e.message.contains("one target type")),
        "{errors:?}"
    );
}
