//! An entry can start over every day or every week. The host needs the field
//! that says so and, for a reward that waits, one fact.
#![cfg(test)]
#![cfg(unix)]

use std::fs;

use atoll_part::{Pace, Rhythm, check_draft};
use serde_json::{Value, json};
use tempfile::TempDir;

const MANIFEST: &str = r#"
format=1
id="garden.gifts"
version="1.0.0"
host="^1"
rights=["content.read","garden.read"]
provide=[
  {kind="type",id="garden.gift",file="gift.json"},
  {kind="state",id="garden.visit",file="visit.json",retention_days=90,key=[
    {name="gift",kind="entry",definition="garden.gift"},{name="player",kind="player"}
  ]},
  {kind="state",id="garden.day",file="visit.json",retention_days=90,key=[
    {name="gift",kind="entry",definition="garden.gift"},{name="player",kind="player"},{name="day",kind="number"}
  ]},
  {kind="fact",id="garden.waiting",file="waiting.json"}
]
"#;

fn gift() -> Value {
    json!({"version":1,"json_schema":{"type":"object","properties":{
            "often":{"type":"string","enum":["once","day","week"]},
            "size":{"type":"string","enum":["once","large"]},
            "days":{"type":"array","items":{"type":"string","enum":["day"]}},
            "free":{"type":"string"}}},
        "rhythm":{"field":"/often","keep_while":"garden.waiting"}})
}

fn waiting() -> Value {
    json!({"version":1,"state":"garden.visit","field":"/phase","equals":"ready","right":"garden.read"})
}

fn folder() -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
    write(&dir, "gift.json", &gift());
    write(&dir, "waiting.json", &waiting());
    let visit = json!({"version":1,"json_schema":{"type":"object","properties":{
        "phase":{"type":"string"},"count":{"type":"integer"}}}});
    write(&dir, "visit.json", &visit);
    dir
}

fn write(dir: &TempDir, name: &str, data: &Value) {
    let data = serde_json::to_vec_pretty(data).unwrap();
    fs::write(dir.path().join(name), data).unwrap();
}

#[test]
fn a_rhythm_names_a_field_with_known_choices_and_a_fact_about_one_player() {
    let dir = folder();
    let draft = check_draft(dir.path(), &[]).unwrap();
    let rhythm = draft.documents.definitions["garden.gift"].rhythm.as_ref();
    assert_eq!(
        rhythm.unwrap().keep_while.as_deref(),
        Some("garden.waiting")
    );

    let rejects = |message: &str, line: usize| {
        let errors = check_draft(dir.path(), &[]).unwrap_err();
        let found = errors
            .iter()
            .any(|e| e.message.contains(message) && e.line >= line);
        assert!(found, "{message}: {errors:#?}");
    };
    // The choices are words of the host. A field of the author's own or a
    // field without choices says nothing about a day.
    for field in ["/size", "/free", "/days", "/days/*", "/missing", "often"] {
        let mut wrong = gift();
        wrong["rhythm"]["field"] = json!(field);
        write(&dir, "gift.json", &wrong);
        rejects("only once, day and week", 2);
    }
    write(&dir, "gift.json", &gift());

    for (name, value) in [
        // No fact, a number and a record with another key.
        ("id", json!("garden.gift")),
        ("field", json!("/count")),
        ("state", json!("garden.day")),
    ] {
        let mut type_ = gift();
        let mut fact = waiting();
        match name {
            "id" => type_["rhythm"]["keep_while"] = value,
            "field" => {
                fact[name] = value;
                fact.as_object_mut().unwrap().remove("equals");
            }
            _ => fact[name] = value,
        }
        write(&dir, "gift.json", &type_);
        write(&dir, "waiting.json", &fact);
        rejects("yes or no about one player and one entry", 2);
    }
    write(&dir, "gift.json", &gift());
    write(&dir, "waiting.json", &waiting());

    let visit = json!({"version":1,"json_schema":{"type":"object","properties":{
        "phase":{"type":"string"}}},"rhythm":{"field":"/phase"}});
    write(&dir, "visit.json", &visit);
    rejects("Only the entries of a type can start over", 2);
}

#[test]
fn everybody_can_read_that_a_new_day_has_begun() {
    let dir = folder();
    let mut type_ = gift();
    type_["rhythm"]["message"] = json!("garden.new_day");
    write(&dir, "gift.json", &type_);
    let manifest = MANIFEST.replace(
        "provide=[",
        r#"provide=[{kind="texts",id="garden.english",file="en.json"},"#,
    );
    let sending = manifest.replace("rights=[", r#"rights=["messages.send","#);
    let good = "New gifts are waiting for you.";
    for (manifest, text, wanted) in [
        (&manifest, good, Some("Request messages.send")),
        (&sending, "New gifts for {name}", Some("without braces")),
        (&sending, "", Some("Write garden.new_day in the texts")),
        (&sending, good, None),
    ] {
        fs::write(dir.path().join("part.toml"), manifest).unwrap();
        write(&dir, "en.json", &json!({"garden.new_day": text}));
        let errors = check_draft(dir.path(), &[]).err().unwrap_or_default();
        let mut errors = errors.iter().map(|error| &error.message);
        match wanted {
            Some(wanted) => assert!(errors.any(|e| e.contains(wanted)), "{wanted}"),
            None => assert_eq!(errors.next(), None),
        }
    }
    write(&dir, "en.json", &json!({}));
    let errors = check_draft(dir.path(), &[]).unwrap_err();
    let missing = "Write garden.new_day in the texts";
    assert!(errors.iter().any(|e| e.message.contains(missing)));
}

#[test]
fn an_entry_without_the_field_happens_once() {
    let rhythm: Rhythm = serde_json::from_value(json!({"field":"/often"})).unwrap();
    assert_eq!(rhythm.pace(&json!({})), Some(Pace::Once));
    assert_eq!(rhythm.pace(&json!({"often":"day"})), Some(Pace::Day));
    assert_eq!(rhythm.pace(&json!({"often":"week"})), Some(Pace::Week));
    assert_eq!(rhythm.pace(&json!({"often":"month"})), None);
}
