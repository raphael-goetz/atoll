//! An operation says which player and which entry it is about. Every wrong
//! example here ends with a sentence that tells its author what to change.
#![cfg(test)]
#![cfg(unix)]

use std::fs;

use atoll_part::{About, check_draft};
use serde_json::{Value, json};
use tempfile::TempDir;

const MANIFEST: &str = r#"
format=1
id="club.passes"
version="1.0.0"
host="^1"
rights=["club.write","content.read","messages.send","money.move","rewards.settle"]
provide=[
  {kind="type",id="club.course",file="any.json"},
  {kind="state",id="club.pass",file="any.json",retention_days=90,key=[
    {name="course",kind="entry",definition="club.course"},{name="member",kind="player"}
  ]},
  {kind="service",id="club.desk",file="desk.wasm",definitions=["club.course"],functions={
    stamp={inputs={course="club.course",member="atoll.player",note="atoll.text"},
      reads={pass={state="club.pass",key={course="course",member="member"}}},effects=["atoll.change"]}
  }},
  {kind="operation",id="club.stamp",file="stamp.json"}
]
"#;

fn write(dir: &TempDir, name: &str, data: &Value) {
    fs::write(
        dir.path().join(name),
        serde_json::to_vec_pretty(data).unwrap(),
    )
    .unwrap();
}

fn stamp(about: Value) -> Value {
    let mut operation = json!({
        "version":1,"summary":"Stamp the pass of one member","uses":"club.desk.stamp",
        "right":"club.write","risk":"write",
        "input":{"type":"object","additionalProperties":false,"required":["course","member","note"],"properties":{
            "course":{"type":"string","x-atoll-type":"club.course"},
            "member":{"type":"string","x-atoll-type":"atoll.player"},
            "note":{"type":"string"}
        }},
        "output":{"type":"object","additionalProperties":false,"properties":{}}
    });
    if !about.is_null() {
        operation["about"] = about;
    }
    operation
}

fn both() -> Value {
    json!({"player":"member","entry":"course"})
}

fn folder() -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
    write(
        &dir,
        "any.json",
        &json!({"version":1,"json_schema":{"type":"object"}}),
    );
    write(&dir, "stamp.json", &stamp(both()));
    dir
}

/// Every message for the operation, or none if the part is whole.
fn messages(dir: &TempDir) -> Vec<String> {
    match check_draft(dir.path(), &[]) {
        Ok(_) => vec![],
        Err(problems) => problems
            .into_iter()
            .map(|problem| format!("{}: {}", problem.file, problem.message))
            .collect(),
    }
}

#[track_caller]
fn says(dir: &TempDir, wanted: &[&str]) {
    let messages = messages(dir);
    assert_eq!(messages.len(), wanted.len(), "{messages:#?}");
    for text in wanted {
        assert!(
            messages.iter().any(|m| m.contains(text)),
            "{text}: {messages:#?}"
        );
    }
}

#[test]
fn an_operation_names_its_player_and_its_entry() {
    let dir = folder();
    let draft = check_draft(dir.path(), &[]).unwrap();
    let about = draft.documents.operations["club.stamp"].about.clone();
    let named = About {
        player: Some("member".into()),
        entry: Some("course".into()),
    };
    assert_eq!(about, Some(named));
    for (about, wanted) in [
        (
            Value::Null,
            &[
                "keeps the version of its entry. Name the input that selects the entry in about",
                "belongs to a player. Name the input that selects the player in about",
            ][..],
        ),
        (
            json!({"player":"member"}),
            &["Name the input that selects the entry in about"],
        ),
        (
            json!({"entry":"course"}),
            &["Name the input that selects the player in about"],
        ),
        (
            json!({"player":"note","entry":"course"}),
            &["Name an input of the type atoll.player"],
        ),
        (
            json!({"player":"nobody","entry":"course"}),
            &["Name an input of the type atoll.player"],
        ),
        (
            json!({"player":"member","entry":"note"}),
            &[
                "Name an input with a content type",
                "Name the input that selects the entry in about",
            ],
        ),
        (
            json!({}),
            &[
                "or leave about out",
                "Name the input that selects the entry in about",
                "Name the input that selects the player in about",
            ],
        ),
        (json!({"person":"member"}), &["unknown field `person`"]),
    ] {
        write(&dir, "stamp.json", &stamp(about));
        let messages = messages(&dir);
        assert_eq!(messages.len(), wanted.len(), "{messages:#?}");
        for text in wanted {
            assert!(messages.iter().any(|m| m.contains(text)), "{messages:#?}");
        }
    }
}

#[test]
fn whatever_belongs_to_a_player_or_an_entry_needs_them_in_about() {
    let dir = folder();
    let reads = r#"reads={pass={state="club.pass",key={course="course",member="member"}}},effects=["atoll.change"]"#;
    let pass = |member: &str, rest: &str| {
        format!(
            r#"reads={{pass={{state="club.pass",key={{course="course",member="{member}"}}}}}},{rest}"#
        )
    };
    for (body, about, wanted) in [
        // The other player gets no message and no money by surprise.
        (
            pass("subject", r#"effects=["atoll.change"]"#),
            json!({"entry":"course"}),
            &[
                "belongs to a player",
                "The subject of an operation is its player",
            ][..],
        ),
        (
            pass("caller", r#"effects=["atoll.change"]"#),
            json!({"entry":"course"}),
            &[],
        ),
        (
            pass("caller", r#"effects=["atoll.change","atoll.pay"]"#),
            json!({"entry":"course"}),
            &["A reward belongs to a player and an entry"],
        ),
        (
            r#"effects=["atoll.notify"]"#.to_owned(),
            json!({"entry":"course"}),
            &["A message goes to one player"],
        ),
        (
            r#"accounts={purse="member",till="caller"},effects=["atoll.transfer"]"#.to_owned(),
            json!({"player":"member"}),
            &["The currency of an account comes from an entry"],
        ),
        (
            r#"accounts={purse="member",till="caller"},effects=["atoll.transfer"]"#.to_owned(),
            json!({"entry":"course"}),
            &["Open the account purse for the caller or for the player in about"],
        ),
        (
            r#"accounts={purse="member",till="caller"},effects=["atoll.transfer"]"#.to_owned(),
            both(),
            &[],
        ),
    ] {
        assert!(MANIFEST.contains(reads));
        fs::write(dir.path().join("part.toml"), MANIFEST.replace(reads, &body)).unwrap();
        write(&dir, "stamp.json", &stamp(about));
        says(&dir, wanted);
    }
}
