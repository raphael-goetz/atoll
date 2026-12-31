//! What a function may ask about a player beyond the addressed entry: another
//! entry that this one refers to, and how many entries there are.
#![cfg(test)]
#![cfg(unix)]

use std::fs;

use atoll_part::check_draft;
use serde_json::{Value, json};
use tempfile::TempDir;

const MANIFEST: &str = r#"
format=1
id="farm.trails"
version="1.0.0"
host="^1"
rights=["content.read","farm.read","interactions.read"]
provide=[
  {kind="type",id="farm.trail",file="trail.json"},
  {kind="type",id="farm.sign",file="sign.json"},
  {kind="state",id="farm.walk",file="walk.json",retention_days=90,key=[
    {name="trail",kind="entry",definition="farm.trail"},{name="player",kind="player"}
  ]},
  {kind="state",id="farm.step",file="walk.json",retention_days=90,key=[
    {name="trail",kind="entry",definition="farm.trail"},{name="player",kind="player"},{name="day",kind="number"}
  ]},
  {kind="fact",id="farm.walked",file="walked.json"},
  {kind="fact",id="farm.length",file="length.json"},
  {kind="fact",id="farm.stepped",file="stepped.json"},
  {kind="service",id="farm.run",file="run.wasm",definitions=["farm.trail"],functions={
    begin={inputs={event="atoll.delivery"},
      reads={walk={state="farm.walk",key={trail="event.entry",player="subject"}}},
      facts={before={fact="farm.walked",key={trail="event.entry/after",player="subject"}},
        many={fact="farm.walked",key={player="subject"}}}},
    row={outputs={look="atoll.text",name="atoll.text"},
      facts={before={fact="farm.walked",key={trail="list.entry/after",player="caller"}}}}
  }},
  {kind="list",id="farm.list",file="list.json"},
  {kind="texts",id="farm.texts",file="en.json"}
]
"#;

fn folder() -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
    let write = |name: &str, data: &Value| {
        let data = serde_json::to_vec_pretty(data).unwrap();
        fs::write(dir.path().join(name), data).unwrap();
    };
    let id = json!({"type":"string"});
    write(
        "trail.json",
        &json!({"version":1,"json_schema":{"type":"object","properties":{
            "after":id,"sign":id,"next":{"type":"array","items":id}}},
            "references":{"/after":"farm.trail","/sign":"farm.sign","/next/*":"farm.trail"}}),
    );
    write(
        "sign.json",
        &json!({"version":1,"json_schema":{"type":"object"}}),
    );
    write(
        "walk.json",
        &json!({"version":1,"json_schema":{"type":"object","properties":{
            "phase":{"type":"string"},"length":{"type":"integer"}}}}),
    );
    let fact = |state: &str, field: &str, equals: Value| json!({"version":1,"state":state,"field":field,"equals":equals,"right":"farm.read"});
    write("walked.json", &fact("farm.walk", "/phase", json!("done")));
    write("length.json", &fact("farm.walk", "/length", Value::Null));
    write("stepped.json", &fact("farm.step", "/phase", json!("done")));
    write(
        "list.json",
        &json!({"version":1,"entry":"farm.trail","uses":"farm.run.row","title":"farm.title",
            "looks":[{"id":"open","picture":"minecraft:map"}],
            "empty":"farm.title","failed":"farm.title"}),
    );
    write("en.json", &json!({"farm.title":"Trails"}));
    dir
}

#[test]
fn a_fact_follows_one_reference_or_counts_the_entries_of_a_player() {
    let dir = folder();
    let path = dir.path().join("part.toml");
    check_draft(dir.path(), &[]).unwrap();
    let another = "Follow one reference of the addressed entry";
    let complete = "Bind the complete fact key";
    for (from, to, message) in [
        // The reference has to exist, lead to one entry and to the same type.
        ("event.entry/after", "event.entry/before", another),
        ("event.entry/after", "event.entry/sign", another),
        ("event.entry/after", "event.entry/next/*", another),
        // Each root belongs to its own kind of function.
        ("event.entry/after", "list.entry/after", another),
        ("list.entry/after", "event.entry/after", another),
        ("event.entry/after", "subject/after", another),
        // Only the entry can be left out, and only for a yes or a no.
        (
            "key={player=\"subject\"}",
            "key={trail=\"event.entry\"}",
            complete,
        ),
        ("key={player=\"subject\"}", "key={}", complete),
        (
            "key={player=\"subject\"}",
            "key={player=\"event.entry\"}",
            complete,
        ),
        (
            "{fact=\"farm.walked\",key={player=\"subject\"}}",
            "{fact=\"farm.length\",key={player=\"subject\"}}",
            complete,
        ),
        (
            "{fact=\"farm.walked\",key={player=\"subject\"}}",
            "{fact=\"farm.stepped\",key={player=\"subject\"}}",
            complete,
        ),
        // A record that can change is always the one of the addressed entry.
        (
            "key={trail=\"event.entry\",player=\"subject\"}}},\n",
            "key={trail=\"event.entry/after\",player=\"subject\"}}},\n",
            "Bind the key in declaration order",
        ),
    ] {
        assert!(MANIFEST.contains(from), "{from}");
        fs::write(&path, MANIFEST.replacen(from, to, 1)).unwrap();
        let errors = check_draft(dir.path(), &[]).unwrap_err();
        assert!(
            errors.iter().any(|e| e.message.contains(message)),
            "{to}: {errors:#?}"
        );
    }
}
