//! What players can click, open and type. Every wrong example here ends with
//! a sentence that tells its author what to change.
#![cfg(test)]
#![cfg(unix)]

use std::fs;

use atoll_part::{Draft, check_draft, parse, resolve};
use serde_json::{Value, json};
use tempfile::TempDir;

const MANIFEST: &str = r#"
format=1
id="farm.fields"
version="1.0.0"
host="^1"
rights=["content.read","interactions.read","messages.send"]
words=[{name="water",label="Water a field",entry="farm.field"}]
provide=[
  {kind="type",id="farm.field",file="field.json"},
  {kind="state",id="farm.growth",file="growth.json",retention_days=90,key=[
    {name="field",kind="entry",definition="farm.field"},{name="owner",kind="player"}
  ]},
  {kind="service",id="farm.run",file="run.wasm",definitions=["farm.field"],functions={
    row={outputs={look="atoll.text",name="atoll.text",ripe="atoll.number"},
      reads={growth={state="farm.growth",key={field="list.entry",owner="caller"}}}},
    count={inputs={field="farm.field"},outputs={ripe="atoll.number"},
      reads={growth={state="farm.growth",key={field="field",owner="caller"}}}}
  }},
  {kind="recipe",id="farm.water",file="water.json"},
  {kind="list",id="farm.list",file="list.json",command="fields"},
  {kind="texts",id="farm.texts",file="en.json"}
]
"#;

fn write(dir: &TempDir, name: &str, data: &Value) {
    let data = serde_json::to_vec_pretty(data).unwrap();
    fs::write(dir.path().join(name), data).unwrap();
}

fn list() -> Value {
    json!({
        "version":1,"entry":"farm.field","uses":"farm.run.row","title":"farm.title",
        "looks":[
            {"id":"dry","picture":"minecraft:wheat_seeds","lines":["farm.ripe"],"click":"water"},
            {"id":"ripe","picture":"minecraft:wheat"}
        ],
        "empty":"farm.empty","failed":"farm.failed"
    })
}

fn texts() -> Value {
    json!({
        "farm.title":"Fields","farm.ripe":"{ripe} of 9 are ripe",
        "farm.empty":"You own no field.","farm.failed":"Your fields are out of sight. Try again."
    })
}

fn water() -> Value {
    json!({
        "version":1,"on":{"event":"atoll.interaction.accepted","version":1,"word":"water"},
        "inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"say","uses":"atoll.notify","constants":{"message":"farm.title"}}]
    })
}

fn folder() -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
    let any = json!({"version":1,"json_schema":{"type":"object"}});
    write(&dir, "field.json", &any);
    write(&dir, "growth.json", &any);
    write(&dir, "list.json", &list());
    write(&dir, "en.json", &texts());
    write(&dir, "water.json", &water());
    dir
}

fn draft(dir: &TempDir) -> Draft {
    check_draft(dir.path(), &[]).unwrap()
}

#[track_caller]
fn refused(dir: &TempDir, file: &str, message: &str) {
    let errors = check_draft(dir.path(), &[]).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.file == file && e.message.contains(message)),
        "{message}: {errors:#?}"
    );
}

#[track_caller]
fn manifest(dir: &TempDir, from: &str, to: &str, message: &str) {
    assert!(MANIFEST.contains(from), "{from}");
    fs::write(dir.path().join("part.toml"), MANIFEST.replacen(from, to, 1)).unwrap();
    let errors = check_draft(dir.path(), &[]).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains(message)),
        "{message}: {errors:#?}"
    );
    fs::write(dir.path().join("part.toml"), MANIFEST).unwrap();
}

#[test]
fn a_word_has_a_label_an_entry_and_a_recipe_that_answers() {
    let dir = folder();
    let part = draft(&dir);
    let (line, word) = &part.manifest.words[0];
    assert_eq!((*line, word.name.as_str()), (7, "water"));
    assert_eq!(part.documents.lists["farm.list"].looks.len(), 2);

    for (from, to, message) in [
        (
            "name=\"water\"",
            "name=\"Water it\"",
            "short name such as accept",
        ),
        ("Water a field", "", "label of 1 to 80 characters"),
        (
            "Water a field",
            "Enter your pass-word",
            "Only Studio's own pages ask for a password",
        ),
        (
            "Water a field",
            "Water a field\\n",
            "label of 1 to 80 characters",
        ),
        (
            "entry=\"farm.field\"}]",
            "entry=\"farm.field\"},{name=\"water\",label=\"Again\",entry=\"farm.field\"}]",
            "Declare water once for farm.field",
        ),
        (
            "entry=\"farm.field\"}]",
            "entry=\"farm.barn\"}]",
            "Declare farm.barn as a type",
        ),
        (
            "entry=\"farm.field\"}]",
            "entry=\"farm.field\"},{name=\"mow\",label=\"Mow\",entry=\"farm.field\"}]",
            "Nothing happens on mow yet",
        ),
    ] {
        manifest(&dir, from, to, message);
    }

    let mut recipe = water();
    recipe["on"]["word"] = json!("plough");
    write(&dir, "water.json", &recipe);
    refused(&dir, "water.json", "Declare the word plough");
    recipe["on"].as_object_mut().unwrap().remove("word");
    write(&dir, "water.json", &recipe);
    refused(&dir, "water.json", "Name the declared word");
    recipe["on"] = json!({"event":"atoll.clock.wake","version":1,"word":"water"});
    write(&dir, "water.json", &recipe);
    refused(&dir, "water.json", "Only clicks carry a word");
}

#[test]
fn a_list_names_messages_values_and_words_that_exist() {
    let dir = folder();
    draft(&dir);
    for (path, value, message) in [
        ("/entry", json!("farm.barn"), "Declare farm.barn as a type"),
        (
            "/uses",
            json!("farm.run.other"),
            "Declare the service function",
        ),
        ("/uses", json!("farm.run.count"), "Return the text look"),
        (
            "/title",
            json!("farm.nothing"),
            "Add the message farm.nothing",
        ),
        (
            "/title",
            json!("farm.ripe"),
            "Use only names of texts and numbers",
        ),
        ("/looks", json!([]), "1 to 16 looks"),
        ("/looks/1/id", json!("dry"), "its own short ID"),
        (
            "/looks/0/picture",
            json!("farm:seed"),
            "an item of Minecraft",
        ),
        (
            "/looks/0/click",
            json!("mow"),
            "Declare the word mow for farm.field",
        ),
    ] {
        let mut changed = list();
        *changed.pointer_mut(path).unwrap() = value;
        write(&dir, "list.json", &changed);
        refused(&dir, "list.json", message);
    }
    write(&dir, "list.json", &list());
    let long = "Ripe".repeat(21);
    for (text, message) in [
        ("{rip} of 9", "Use only names of texts and numbers"),
        ("{ripe of 9", "Use only names of texts and numbers"),
        ("\u{a7}aRipe", "without formatting codes"),
        ("", "without formatting codes"),
        (long.as_str(), "plain text of 1 to 80 characters"),
        (
            "Your recovery code, please",
            "Only Studio's own pages ask for a password",
        ),
    ] {
        let mut changed = texts();
        changed["farm.ripe"] = json!(text);
        write(&dir, "en.json", &changed);
        refused(&dir, "list.json", message);
    }
}

#[test]
fn the_function_of_a_list_only_reads_and_belongs_to_the_list_alone() {
    let dir = folder();
    for (from, to, message) in [
        (
            "row={outputs",
            "row={inputs={day=\"atoll.number\"},outputs",
            "only read",
        ),
        (
            "row={outputs",
            "row={effects=[\"atoll.notify\"],outputs",
            "only read",
        ),
        (
            "key={field=\"field\"",
            "key={field=\"list.entry\"",
            "only in the function of a list",
        ),
        (
            "ripe=\"atoll.number\"},\n",
            "ripe=\"atoll.list\"},\n",
            "only texts and numbers",
        ),
        (
            "definitions=[\"farm.field\"]",
            "definitions=[]",
            "Add farm.field to the definitions",
        ),
    ] {
        manifest(&dir, from, to, message);
    }
    let mut recipe = water();
    recipe["steps"][0] = json!({"id":"row","uses":"farm.run.row"});
    write(&dir, "water.json", &recipe);
    refused(&dir, "water.json", "only through that list");
}

#[test]
fn a_command_and_a_word_have_one_owner_who_is_named() {
    let dir = folder();
    for (command, message) in [
        ("party", "/party already belongs to Atoll"),
        ("gamemode", "/gamemode already belongs to Minecraft"),
        ("Fields", "up to 32 lowercase letters"),
        ("/fields", "up to 32 lowercase letters"),
        ("passwort", "Only Studio's own pages ask for a password"),
    ] {
        manifest(&dir, "\"fields\"", &format!("\"{command}\""), message);
    }
    let farm = parse(MANIFEST).unwrap();
    let other = MANIFEST
        .replace("farm.fields", "barn.yard")
        .replace("id=\"farm.", "id=\"barn.")
        .replace("farm.growth", "barn.growth");
    let clash = other.replace(
        "provide=[",
        "require=[{id=\"farm.fields\",version=\"^1\"}]\nprovide=[",
    );
    let errors = resolve(&[farm.clone(), parse(&clash).unwrap()]).unwrap_err();
    for message in [
        "The command /fields already belongs to farm.fields",
        "The word water for farm.field already belongs to farm.fields",
    ] {
        assert!(
            errors
                .iter()
                .any(|e| e.file == "barn.yard/part.toml" && e.message.contains(message)),
            "{errors:#?}"
        );
    }
    let own = clash
        .replace("\"fields\"", "\"barns\"")
        .replace("name=\"water\"", "name=\"harvest\"");
    resolve(&[farm, parse(&own).unwrap()]).unwrap();
}

#[test]
fn a_recipe_can_answer_the_word_of_a_direct_dependency() {
    let farm = folder();
    let base = draft(&farm);
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let source = "format=1\nid='rain.cloud'\nversion='1.0.0'\nhost='^1'\nrights=['interactions.read','messages.send']\nrequire=[{id='farm.fields',version='^1'}]\nprovide=[{kind='recipe',id='rain.water',file='water.json'}]\n";
    fs::write(dir.path().join("part.toml"), source).unwrap();
    write(&dir, "water.json", &water());
    let alone = check_draft(dir.path(), &[]).unwrap_err();
    assert!(alone.iter().any(|e| e.message.contains("farm.fields")));
    let part = check_draft(dir.path(), &[base]).unwrap();
    let on = part.documents.recipes["rain.water"].on.as_ref().unwrap();
    assert_eq!(on.word.as_deref(), Some("water"));
}
