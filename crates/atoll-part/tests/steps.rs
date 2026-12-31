//! A step runs with the rights of both sides. A dependency lends none.
#![cfg(test)]
#![cfg(unix)]

use std::{collections::BTreeMap, path::Path};

use atoll_part::{ActiveSet, Checked, Problem, Replacement, check_files};
use serde_json::{Value, json};

type Files = BTreeMap<String, Vec<u8>>;

const OWNER: &str = "trail.beacon_quests";
const ALL: &str = r#""content.read","messages.send","rewards.settle","events.publish","demo.use""#;

/// The example, with a function that only calculates. `guard` puts a right
/// on the functions that work with progress.
fn quests(guard: bool) -> Files {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let mut files = atoll_part::read_folder(&folder).unwrap();
    files.remove("part.lock");
    let mut header = String::from_utf8(files["part.toml"].clone()).unwrap();
    header = header.replacen(
        "provide = [",
        r#"provide = [
    { kind="service", id="trail.sums", file="components/quests.wasm", definitions=[],
      functions={ double={ inputs={eligible="atoll.boolean"}, outputs={eligible="atoll.boolean"} } } },"#,
        1,
    );
    if guard {
        header = header.replacen("rights = [", "rights = [\n    \"trail.progress.write\",", 1);
        for name in ["qualify", "advance", "turn_in", "participation"] {
            header = header.replacen(
                &format!("        {name}={{"),
                &format!("        {name}={{\n            right=\"trail.progress.write\","),
                1,
            );
        }
    }
    files.insert("part.toml".into(), header.into_bytes());
    files
}

fn event(uses: &str, constants: &Value) -> Value {
    json!({
        "version":1, "inputs":{"event":"atoll.delivery"}, "outputs":{},
        "steps":[{"id":"run","uses":uses,"constants":constants}],
        "connections":[{"id":"event","from":"input.event","to":"run.event"}]
    })
}

fn sum(uses: &str) -> Value {
    json!({
        "version":1, "inputs":{"eligible":"atoll.boolean"}, "outputs":{"eligible":"atoll.boolean"},
        "steps":[{"id":"run","uses":uses}],
        "connections":[
            {"id":"in","from":"input.eligible","to":"run.eligible"},
            {"id":"out","from":"run.eligible","to":"output.eligible"}
        ]
    })
}

fn consumer(rights: &str, provide: &str, file: &Value) -> Files {
    let header = format!(
        r#"
format=1
id="demo.consumer"
version="1.0.0"
host="^1"
rights=[{rights}]
require=[{{id="{OWNER}",version="^1"}}]
provide=[{provide}]
"#
    );
    BTreeMap::from([
        ("part.toml".into(), header.into_bytes()),
        ("file.json".into(), serde_json::to_vec(file).unwrap()),
    ])
}

const RECIPE: &str = r#"{kind="recipe",id="demo.recipe",file="file.json"}"#;

fn check(files: Files, set: &[Checked]) -> Result<Checked, Vec<Problem>> {
    check_files(files, set, &[], &BTreeMap::new())
}

fn refused(result: Result<Checked, Vec<Problem>>, file: &str, message: &str) {
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.file == file && e.message.contains(message)),
        "{errors:#?}"
    );
}

#[test]
fn a_recipe_cannot_start_with_an_event_that_only_webhooks_get() {
    let start = |event: &str| {
        let mut files = quests(false);
        let header = std::str::from_utf8(&files["part.toml"]).unwrap();
        let header = header.replacen("rights = [", "rights = [\n    \"webhooks.manage\",", 1);
        files.insert("part.toml".into(), header.into_bytes());
        let file = "recipes/advance.json";
        let mut recipe: Value = serde_json::from_slice(&files[file]).unwrap();
        recipe["on"]["event"] = json!(event);
        files.insert(file.into(), serde_json::to_vec(&recipe).unwrap());
        check(files, &[])
    };
    start("atoll.round.confirmed").unwrap();
    for event in [
        "sanction.decided",
        "case.opened",
        "kraken.release.published",
    ] {
        let message = format!("{event} goes to webhooks only");
        refused(start(event), "recipes/advance.json", &message);
    }
}

#[test]
fn records_of_a_part_stay_closed_until_its_author_puts_a_right_on_the_function() {
    let set = [check(quests(false), &[]).unwrap()];
    let closed = "works with records, events or payments of trail.beacon_quests";
    // Neither a direct call nor the owner's inner recipe opens the progress.
    for (uses, constants) in [
        ("trail.quests.advance", json!({"eligible":true})),
        ("trail.quests.turn_in", json!({})),
        ("trail.quests.qualify", json!({})),
        ("trail.qualify", json!({})),
    ] {
        let recipe = event(uses, &constants);
        refused(
            check(consumer(ALL, RECIPE, &recipe), &set),
            "file.json",
            closed,
        );
    }
    let operation = |right: &str| {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = folder.join("../../examples/parts/beacon-quests/types/participation.json");
        let mut operation: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        operation["right"] = json!(right);
        let provide = r#"{kind="operation",id="demo.open",file="file.json"}"#;
        consumer(&format!("{ALL},\"network.read\""), provide, &operation)
    };
    refused(check(operation("network.read"), &set), "file.json", closed);
    // A function that only calculates is free.
    check(consumer("", RECIPE, &sum("trail.sums.double")), &set).unwrap();

    let set = [check(quests(true), &[]).unwrap()];
    assert!(set[0].documents.rights.contains("trail.progress.write"));
    let held = format!("{ALL},\"trail.progress.write\"");
    let turn_in = event("trail.quests.turn_in", &json!({}));
    check(consumer(&held, RECIPE, &turn_in), &set).unwrap();
    // The caller answers for the effects as well as for the function.
    for right in [
        "trail.progress.write",
        "rewards.settle",
        "events.publish",
        "messages.send",
        "content.read",
    ] {
        let less = held.replace(right, "demo.other");
        let missing = format!("Request {right} in part.toml to use trail.quests.turn_in");
        refused(
            check(consumer(&less, RECIPE, &turn_in), &set),
            "file.json",
            &missing,
        );
    }
    let inner = event("trail.qualify", &json!({}));
    let less = held.replace("trail.progress.write", "demo.other");
    refused(
        check(consumer(&less, RECIPE, &inner), &set),
        "file.json",
        "Request trail.progress.write",
    );
}

// Both parts can come first. The one that comes second is refused.
#[test]
fn whoever_uses_a_recipe_needs_the_rights_of_a_step_that_another_part_fills() {
    let owner = || check(quests(true), &[]).unwrap();
    let held = r#""content.read","trail.progress.write""#;
    let user = |rights: &str| consumer(rights, RECIPE, &event("trail.qualify", &json!({})));
    let rules = || {
        let recipe = json!({
            "version":1, "inputs":{"event":"atoll.delivery"}, "outputs":{"eligible":"atoll.boolean"},
            "steps":[
                {"id":"ask","uses":"trail.quests.qualify"},
                {"id":"tell","uses":"atoll.notify","constants":{"message":"hello"}}
            ],
            "connections":[
                {"id":"in","from":"input.event","to":"ask.event"},
                {"id":"out","from":"ask.eligible","to":"output.eligible"}
            ]
        });
        let provide = r#"{kind="recipe",id="demo.rules",file="file.json"}"#;
        let mut files = consumer(&format!(r#"{held},"messages.send""#), provide, &recipe);
        let header = std::str::from_utf8(&files["part.toml"]).unwrap();
        let header = header.replacen("demo.consumer", "demo.rulebook", 1);
        let replace = r#"replace=[{recipe="trail.qualify",step="map_win",with="demo.rules"}]"#;
        files.insert(
            "part.toml".into(),
            format!("{header}{replace}").into_bytes(),
        );
        files
    };
    let after = |files: Files| {
        let owner = owner();
        let part = check(files, std::slice::from_ref(&owner)).unwrap();
        [owner, part]
    };
    let missing = "Request messages.send in part.toml to use";

    let first = after(user(held));
    let message = format!(
        "demo.consumer uses trail.qualify. A part needs every right that its steps use. {missing} demo.rules"
    );
    refused(check(rules(), &first), "part.toml", &message);
    let first = after(rules());
    refused(
        check(user(held), &first),
        "file.json",
        &format!("{missing} trail.qualify"),
    );

    let all = format!(r#"{held},"messages.send""#);
    check(user(&all), &first).unwrap();
    check(rules(), &after(user(&all))).unwrap();
}

#[test]
fn a_saved_or_replaced_step_needs_the_same_rights_and_the_editor_offers_no_other() {
    let owner = check(quests(false), &[]).unwrap();
    let set = [owner];
    let own = sum("trail.sums.double");
    let files = consumer("", RECIPE, &own);
    let saved = |uses: &str| {
        let mut document = own.clone();
        document["steps"][0]["uses"] = json!(uses);
        BTreeMap::from([("demo.recipe".to_owned(), document)])
    };
    check_files(files.clone(), &set, &[], &saved("trail.sums.double")).unwrap();

    // Another part puts an inner recipe of the owner into its own step.
    let mut outer = event("demo.inner", &json!({}));
    outer["outputs"] = json!({"eligible":"atoll.boolean"});
    let result = json!({"id":"out","from":"run.eligible","to":"output.eligible"});
    outer["connections"].as_array_mut().unwrap().push(result);
    let mut inner = outer.clone();
    inner["steps"] = json!([{"id":"run","uses":"trail.sums.double","constants":{"eligible":true}}]);
    inner["connections"] = json!([{"id":"out","from":"run.eligible","to":"output.eligible"}]);
    let provide = format!(r#"{RECIPE},{{kind="recipe",id="demo.inner",file="inner.json"}}"#);
    let mut both = consumer(ALL, &provide, &outer);
    both.insert("inner.json".into(), serde_json::to_vec(&inner).unwrap());
    let choice = |with: &str| Replacement {
        recipe: "demo.recipe".into(),
        step: "run".into(),
        with: with.into(),
    };
    check(both.clone(), &set).unwrap();
    refused(
        check_files(both, &set, &[choice("trail.qualify")], &BTreeMap::new()),
        "part.toml",
        "works with records, events or payments of trail.beacon_quests",
    );

    let part = check(files, &set).unwrap();
    let grants: BTreeMap<_, _> = [&set[0], &part]
        .map(|p| (p.manifest.id.clone(), p.manifest.rights.clone()))
        .into();
    let [owner] = set;
    let active = ActiveSet::from_checked(1, vec![owner, part], &grants, |_| None).unwrap();
    let steps = active.steps(active.part("demo.consumer").unwrap());
    assert!(steps.contains_key("trail.sums.double"));
    for closed in ["trail.quests.qualify", "trail.qualify", "trail.finished"] {
        assert!(!steps.contains_key(closed), "{closed}");
    }
    let steps = active.steps(active.part(OWNER).unwrap());
    assert!(steps.contains_key("trail.quests.qualify"));
}
