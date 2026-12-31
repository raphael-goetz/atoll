//! A record selection is part of the authority granted to a service.
#![cfg(test)]
#![cfg(unix)]

use std::fs;

use atoll_part::{Draft, check_draft};
use serde_json::{Value, json};
use tempfile::TempDir;

const MANIFEST: &str = r#"
format=1
id="league.seasons"
version="1.0.0"
host="^1"
rights=["content.read","league.read","players.read","league.lead"]
provide=[
  {kind="type",id="league.season",file="season.json"},
  {kind="state",id="league.score",file="score.json",retention_days=90,key=[
    {name="season",kind="entry",definition="league.season"},{name="member",kind="player"}
  ]},
  {kind="fact",id="league.leader",file="leader.json"},
  {kind="service",id="league.board",file="board.wasm",definitions=["league.season"],functions={
    show={inputs={season="league.season"},reads={rows={state="league.score",key={season="season"},limit=256}}},
    update={inputs={event="atoll.delivery",winner="atoll.player"},
      reads={row={state="league.score",key={season="event.entry",member="event.subject"},cutoff={entry="season",field="/ends"}}},
      accounts={prize="row",recipient="winner"}}
  }},
  {kind="operation",id="league.show",file="show.json"}
]
"#;

fn write(dir: &TempDir, name: &str, data: Value) {
    fs::write(
        dir.path().join(name),
        serde_json::to_vec_pretty(&data).unwrap(),
    )
    .unwrap();
}

fn projection() -> Value {
    json!({"version":1,"state":"league.score","field":"/rank","equals":"leader","right":"league.lead"})
}

fn folder() -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
    write(
        &dir,
        "season.json",
        json!({
            "version":1,"json_schema":{"type":"object","properties":{"ends":{"type":"integer"}}}
        }),
    );
    write(
        &dir,
        "score.json",
        json!({
            "version":1,"json_schema":{"type":"object","properties":{
                "rank":{"type":"string"},"score":{"type":"integer"},
                "team":{"type":"array","items":{"type":"string"}}}},
            "players":["/team"]
        }),
    );
    write(&dir, "leader.json", projection());
    write(
        &dir,
        "show.json",
        json!({
            "version":1,"summary":"Read this season's standings","right":"league.read",
            "uses":"league.board.show","risk":"read",
            "input":{"type":"object","properties":{"season":{"type":"string"}},"required":["season"],"additionalProperties":false},
            "output":{"type":"object","properties":{},"additionalProperties":false}
        }),
    );
    check_draft(dir.path(), &[]).unwrap();
    dir
}

fn rejects(dir: &TempDir, deps: &[Draft], message: &str) {
    let errors = check_draft(dir.path(), deps).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains(message)),
        "{errors:#?}"
    );
}

#[test]
fn one_bounded_page_uses_the_declared_prefix_and_cannot_fund_an_account() {
    let dir = folder();
    for (from, to, message) in [
        (
            "season=\"season\"",
            "member=\"caller\"",
            "declaration order",
        ),
        (",limit=256", "", "page limit"),
        ("limit=256", "limit=0", "page limit"),
        ("limit=256", "limit=257", "page limit"),
        (
            "season=\"season\"",
            "season=\"season\",member=\"caller\"",
            "Omit the page limit",
        ),
        (
            "limit=256}",
            "limit=1},extra={state=\"league.score\",key={},limit=1}",
            "at most one page",
        ),
        (
            "limit=256}}",
            "limit=1}},accounts={source=\"rows\"}",
            "one exact record",
        ),
    ] {
        fs::write(dir.path().join("part.toml"), MANIFEST.replace(from, to)).unwrap();
        rejects(&dir, &[], message);
    }
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
    let path = dir.path().join("show.json");
    let operation = fs::read_to_string(&path).unwrap();
    fs::write(path, operation.replace("\"read\"", "\"write\"")).unwrap();
    rejects(&dir, &[], "only in a read operation");
}

#[test]
fn event_paths_need_a_delivery_and_deadlines_need_a_bound_integer() {
    let dir = folder();
    for (from, to, message) in [
        ("event.entry", "winner", "matching types"),
        ("event.subject", "event.entry", "matching types"),
        ("atoll.delivery", "atoll.text", "matching types"),
        ("event.subject", "event.body.", "matching types"),
        (
            "league.score\",key={season=\"event",
            "league.season\",key={season=\"event",
            "state owned by this part",
        ),
        ("entry=\"season\"", "entry=\"member\"", "pinned entry key"),
        ("/ends", "/missing", "integer cutoff"),
        (
            "recipient=\"winner\"",
            "recipient=\"event\"",
            "one exact record",
        ),
    ] {
        fs::write(dir.path().join("part.toml"), MANIFEST.replace(from, to)).unwrap();
        rejects(&dir, &[], message);
    }
    let body = MANIFEST.replace("event.subject", "event.body.winner");
    fs::write(dir.path().join("part.toml"), body).unwrap();
    check_draft(dir.path(), &[]).unwrap();
}

#[test]
fn a_service_that_receives_entries_may_read_content() {
    let dir = folder();
    let quiet = MANIFEST.replace("\"content.read\",", "");
    fs::write(dir.path().join("part.toml"), quiet).unwrap();
    rejects(&dir, &[], "Request content.read to hand published entries");
}

#[test]
fn player_marks_refer_to_distinct_private_ids() {
    let dir = folder();
    let data = fs::read(dir.path().join("score.json")).unwrap();
    let mut score: Value = serde_json::from_slice(&data).unwrap();
    for paths in [
        json!(["/team", "/team/*"]),
        json!(["/score"]),
        json!(["/unknown"]),
    ] {
        score["players"] = paths;
        write(&dir, "score.json", score.clone());
        rejects(&dir, &[], "private string IDs");
    }
    score["players"] = json!(["/team"]);
    score["references"] = json!({"/team/*":"league.season"});
    write(&dir, "score.json", score);
    rejects(&dir, &[], "private string IDs");
}

#[test]
fn saved_records_have_no_converter_yet() {
    let dir = folder();
    let schema = json!({"type":"object","properties":{"rank":{"type":"string"}}});
    write(
        &dir,
        "score.json",
        json!({"version":2,"json_schema":schema,"migrations":{"1":"league.board.update"}}),
    );
    rejects(&dir, &[], "not available yet");
    write(
        &dir,
        "score.json",
        json!({"version":2,"json_schema":schema}),
    );
    check_draft(dir.path(), &[]).unwrap();
}

#[test]
fn a_fact_projects_one_scalar_and_cannot_guard_an_operation_yet() {
    let dir = folder();
    for (name, value, message) in [
        ("right", json!("league.secret"), "read right"),
        ("version", json!(0), "positive version"),
        ("equals", json!(123), "one scalar"),
        ("field", json!("/team/*"), "one scalar"),
        ("field", json!("/missing"), "one scalar"),
        ("state", json!("league.season"), "one scalar"),
    ] {
        let mut fact = projection();
        fact[name] = value;
        write(&dir, "leader.json", fact);
        rejects(&dir, &[], message);
    }
    write(&dir, "leader.json", projection());
    let data = fs::read(dir.path().join("show.json")).unwrap();
    let mut operation: Value = serde_json::from_slice(&data).unwrap();
    operation["requires"] =
        json!({"fact":"league.leader","key":{"season":"season","member":"caller"}});
    write(&dir, "show.json", operation);
    rejects(&dir, &[], "not available yet");
}

#[test]
fn a_consumer_can_read_only_the_granted_fact_with_its_entire_key() {
    let provider = folder();
    let deps = [check_draft(provider.path(), &[]).unwrap()];
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let consumer = r#"
format=1
id="league.awards"
version="1.0.0"
host="^1"
rights=["content.read","league.lead"]
require=[{id="league.seasons",version="^1"}]
provide=[{kind="service",id="awards.run",file="awards.wasm",definitions=["league.season"],functions={
  select={inputs={season="league.season"},facts={leader={fact="league.leader",key={season="season",member="subject"}}}}
}}]
"#;
    let path = dir.path().join("part.toml");
    fs::write(&path, consumer).unwrap();
    check_draft(dir.path(), &deps).unwrap();
    for (from, to, message) in [
        (",\"league.lead\"", "", "read right"),
        (",member=\"subject\"", "", "complete fact key"),
        ("member=\"subject\"", "member=\"season\"", "matching types"),
        ("league.leader", "league.score", "Name a fact"),
    ] {
        fs::write(&path, consumer.replace(from, to)).unwrap();
        rejects(&dir, &deps, message);
    }
}

#[test]
fn proposed_changes_and_transfers_need_handles_from_the_same_function() {
    let dir = folder();
    let path = dir.path().join("part.toml");
    let valid = MANIFEST
        .replace("rights=[", "rights=[\"money.move\",")
        .replace(
            "accounts={prize",
            "effects=[\"atoll.change\",\"atoll.transfer\"],accounts={prize",
        );
    fs::write(&path, &valid).unwrap();
    check_draft(dir.path(), &[]).unwrap();
    fs::write(&path, valid.replace(",recipient=\"winner\"", "")).unwrap();
    rejects(&dir, &[], "both account handles");
    let no_read = valid.replace("update={", "empty={effects=[\"atoll.change\"]},update={");
    fs::write(&path, no_read).unwrap();
    rejects(&dir, &[], "Select an exact record");
}
