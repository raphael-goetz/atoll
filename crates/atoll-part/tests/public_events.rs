//! Public event shapes name every field, including those inside arrays.
#![cfg(unix)]

use std::fs;

use atoll_part::check;
use serde_json::json;

#[test]
fn the_only_public_fields_are_the_ones_named_in_the_event() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("part.toml"),
        r#"
format = 1
id = "round.reports"
version = "1.0.0"
host = "^1"
rights = ["round.read"]
[[provide]]
kind = "event"
id = "round.finished"
file = "event.json"
right = "round.read"
"#,
    )
    .unwrap();
    let inspect = |schema| {
        let event = json!({"version":1,"json_schema":schema});
        fs::write(
            root.join("event.json"),
            serde_json::to_string_pretty(&event).unwrap(),
        )
        .unwrap();
        check(root)
    };
    let mut event = json!({
        "type":"object", "additionalProperties":false,
        "properties":{
            "outcome":{"const":"finished"},
            "results":{"type":"array","items":{"$ref":"#/$defs/result"}}
        },
        "$defs":{"result":{
            "type":"object", "additionalProperties":false,
            "properties":{"rank":{"type":"integer"}}
        }}
    });
    inspect(event.clone()).unwrap();
    let reject = |schema| {
        let errors = inspect(schema).unwrap_err();
        assert!(
            errors.iter().any(|e| e.file == "event.json"
                && e.line > 1
                && e.message.contains("public event fields")),
            "{errors:?}"
        );
    };
    let mut pattern = event.clone();
    pattern["patternProperties"] = json!({".*":{}});
    reject(pattern);
    let mut nested = event.clone();
    nested["$defs"]["result"]["additionalProperties"] = json!(true);
    reject(nested);
    let mut implicit = event.clone();
    implicit["properties"]["payload"] = json!({});
    reject(implicit);
    let mut prefix = event.clone();
    prefix["properties"]["results"]["prefixItems"] = json!([{}]);
    reject(prefix);
    event["$defs"]["result"]["patternProperties"] = json!({".*":{}});
    reject(event);
}
