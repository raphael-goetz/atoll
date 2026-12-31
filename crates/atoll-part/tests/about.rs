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
rights=["club.write","content.read","messages.send","money.move","players.read","rewards.settle"]
provide=[
  {kind="type",id="club.course",file="any.json"},
  {kind="state",id="club.pass",file="any.json",retention_days=90,key=[
    {name="course",kind="entry",definition="club.course"},{name="member",kind="player"}
  ]},
  {kind="service",id="club.desk",file="desk.wasm",definitions=["club.course"],functions={
    stamp={inputs={course="club.course",member="atoll.player",note="atoll.text"},
      reads={pass={state="club.pass",key={course="course",member="member"}}},effects=["atoll.change"]}
  }},
  {kind="operation",id="club.stamp",file="stamp.json"},
  {kind="page",id="club.staff",file="page.json"}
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

fn page() -> Value {
    json!({
        "version":1,"address":"passes","title":"Passes","reads":{},
        "blocks":[
            {"id":"who","label":"Pass","widget":{"kind":"operation_form","operation":"club.stamp","fields":[
                {"path":"/course","label":"Course","picker":"club.course"},
                {"path":"/member","label":"Member","picker":"atoll.player"},
                {"path":"/note","label":"Note"}
            ]}},
            {"id":"send","label":"Stamp the pass","widget":{"kind":"action","call":{"operation":"club.stamp",
                "arguments":{"course":"who.course","member":"who.member","note":"who.note"}}}}
        ]
    })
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
    write(&dir, "page.json", &page());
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
        // A description that nobody can read costs the page its operation.
        let messages: Vec<_> = messages
            .iter()
            .filter(|message| message.starts_with("stamp.json"))
            .collect();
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

#[test]
fn an_operation_opens_no_record_of_a_player_that_about_does_not_name() {
    let dir = folder();
    let mut operation = stamp(both());
    operation["input"]["required"] = json!(["course", "member", "note", "friend"]);
    let player = json!({"type":"string","x-atoll-type":"atoll.player"});
    operation["input"]["properties"]["friend"] = player;
    write(&dir, "stamp.json", &operation);
    let mut form = page();
    let fields = form["blocks"][0]["widget"]["fields"].as_array_mut();
    let field = json!({"path":"/friend","label":"Friend","picker":"atoll.player"});
    fields.unwrap().push(field);
    form["blocks"][1]["widget"]["call"]["arguments"]["friend"] = json!("who.friend");
    write(&dir, "page.json", &form);

    let own = r#"pass={state="club.pass",key={course="course",member="member"}}"#;
    let inputs = r#"member="atoll.player","#;
    assert!(MANIFEST.contains(own) && MANIFEST.contains(inputs));
    let manifest = MANIFEST.replace(inputs, &format!(r#"{inputs}friend="atoll.player","#));
    let refused = "Read the record of club.pass for the caller or for the player in about";
    for (member, wanted) in [("friend", &[refused][..]), ("caller", &[])] {
        let other = own
            .replace("pass=", "other=")
            .replace(r#"member="member""#, &format!(r#"member="{member}""#));
        let body = manifest.replace(own, &format!("{own},{other}"));
        fs::write(dir.path().join("part.toml"), body).unwrap();
        says(&dir, wanted);
    }
}

#[test]
fn a_form_offers_entries_and_players_for_the_inputs_of_an_operation() {
    let dir = folder();
    says(&dir, &[]);
    let draft = check_draft(dir.path(), &[]).unwrap();
    let staff = &draft.documents.pages["club.staff"];
    assert!(staff.picks_entries() && staff.picks_players());

    for (field, picker) in [(0, "atoll.map"), (1, "club.course"), (2, "atoll.player")] {
        let mut wrong = page();
        wrong["blocks"][0]["widget"]["fields"][field]["picker"] = json!(picker);
        write(&dir, "page.json", &wrong);
        says(&dir, &["Match the picker"]);
    }
    write(&dir, "page.json", &page());
    let quiet = MANIFEST.replace("\"players.read\",", "");
    fs::write(dir.path().join("part.toml"), quiet).unwrap();
    says(
        &dir,
        &["Request players.read in part.toml to offer players in a form"],
    );
}
