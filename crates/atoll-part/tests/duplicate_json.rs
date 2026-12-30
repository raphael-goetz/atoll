//! A second spelling of the same JSON key must never change a checked part.

#![cfg(test)]
#![cfg(unix)]

use std::{fs, path::Path};

use atoll_part::check;

const HEADER: &str = "format = 1\nid = 'demo.part'\nversion = '1.0.0'\nhost = '^1'\n";

fn folder(kind: &str, data: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let manifest =
        format!("{HEADER}[[provide]]\nkind = '{kind}'\nid = 'demo.item'\nfile = 'item.json'\n");
    fs::write(dir.path().join("part.toml"), manifest).unwrap();
    fs::write(dir.path().join("item.json"), data).unwrap();
    dir
}

fn duplicate(root: &Path, file: &str, line: usize, name: &str) {
    let errors = check(root).unwrap_err();
    assert!(
        errors.iter().any(|e| e.file == file
            && e.line == line
            && e.message.contains("Duplicate JSON name")
            && e.message.contains(name)),
        "{errors:?}"
    );
}

#[test]
fn escaped_port_name_cannot_replace_the_first_input() {
    let dir = folder(
        "recipe",
        r#"{
  "version": 1,
  "inputs": {
    "key": "demo.wrong",
    "\u006bey": "demo.key"
  },
  "outputs": {},
  "steps": [{"id":"turn","uses":"atoll.notify"}],
  "connections": []
}"#,
    );
    duplicate(dir.path(), "item.json", 5, "key");
}

#[test]
fn keys_are_unique_per_object_including_objects_in_arrays() {
    let dir = folder(
        "type",
        r#"{"version":1,"json_schema":{"type":"object","examples":[{"step":false},{"step":[null,1,-1,2.5,"win"]}]}}"#,
    );
    check(dir.path()).unwrap();
    fs::write(
        dir.path().join("item.json"),
        "[{\"step\":false},{\"step\":true,\n\"step\":false}]",
    )
    .unwrap();
    duplicate(dir.path(), "item.json", 2, "step");
}

#[test]
fn a_matching_last_digest_does_not_make_an_ambiguous_lock_valid() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("part.toml"), HEADER).unwrap();
    let lock = check(dir.path()).unwrap().lock;
    let encoded = serde_json::to_string(&lock)
        .unwrap()
        .replace("\"part.toml\":", "\"part.toml\":\"wrong\",\n\"part.toml\":");
    fs::write(dir.path().join("part.lock"), encoded).unwrap();
    duplicate(dir.path(), "part.lock", 2, "part.toml");
}
