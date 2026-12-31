//! An operator changes a recipe without touching the folder of its part.
#![cfg(test)]
#![cfg(unix)]

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use atoll_part::{ActiveSet, Problem, check_files, recipe::rebase};
use serde_json::{Value, json};

const FOLDER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../examples/parts/beacon-quests"
);
const NAME: &str = "trail.advance";

fn files() -> BTreeMap<String, Vec<u8>> {
    atoll_part::read_folder(Path::new(FOLDER)).unwrap()
}

fn supplied() -> Value {
    serde_json::from_slice(&files()["recipes/advance.json"]).unwrap()
}

fn own(document: &Value) -> BTreeMap<String, Value> {
    BTreeMap::from([(NAME.to_owned(), document.clone())])
}

fn refused(document: &Value, message: &str) {
    let errors: Vec<Problem> = check_files(files(), &[], &[], &own(document)).unwrap_err();
    assert!(
        errors.iter().any(|e| e.message.contains(message)),
        "{errors:#?}"
    );
}

#[test]
fn an_own_version_runs_while_the_lock_names_the_supplied_file() {
    let before = check_files(files(), &[], &[], &BTreeMap::new()).unwrap();
    let mut document = supplied();
    document["steps"][0]["uses"] = json!("trail.quests.qualify");
    let after = check_files(files(), &[], &[], &own(&document)).unwrap();
    assert_eq!(after.lock, before.lock);
    let uses =
        |checked: &atoll_part::Checked| checked.documents.recipes[NAME].steps[0].uses.clone();
    assert_eq!(uses(&before), "trail.qualify");
    assert_eq!(uses(&after), "trail.quests.qualify");

    // The wiring of the own version is checked, not that of the folder.
    document["connections"]
        .as_array_mut()
        .unwrap()
        .retain(|wire| wire["to"] != "advance.eligible");
    refused(&document, "Connect advance.eligible to a source");
    document["steps"][1]["constants"] = json!({"eligible":true});
    check_files(files(), &[], &[], &own(&document)).unwrap();

    // Others rely on everything outside the steps and connections.
    for (field, value) in [
        ("version", json!(2)),
        ("on", Value::Null),
        (
            "inputs",
            json!({"event":"atoll.delivery", "extra":"atoll.text"}),
        ),
        ("outputs", json!({})),
    ] {
        let mut other = supplied();
        other[field] = value;
        refused(
            &other,
            "Change only the steps and connections of trail.advance",
        );
    }
    let missing = BTreeMap::from([("trail.gone".to_owned(), supplied())]);
    let errors = check_files(files(), &[], &[], &missing).unwrap_err();
    assert!(errors[0].message.contains("Recipe trail.gone is missing"));
}

#[test]
fn a_recipe_can_use_functions_facts_and_inner_recipes_with_equal_ports() {
    let set = ActiveSet::from_folders(1, &[PathBuf::from(FOLDER)]).unwrap();
    let part = set.part("trail.beacon_quests").unwrap();
    let steps = set.steps(part);
    assert_eq!(steps["trail.qualify"], steps["trail.quests.qualify"]);
    assert_ne!(steps["trail.quests.accept"], steps["trail.quests.advance"]);
    assert!(steps.contains_key("atoll.notify"));
    // An event starts these. No other recipe can take them as a step.
    assert!(!steps.contains_key(NAME) && !steps.contains_key("trail.accept"));
    for (name, signature) in &steps {
        assert_eq!(set.step(name).as_ref(), Some(signature), "{name}");
    }
}

#[test]
fn a_new_version_keeps_local_changes_or_names_what_is_in_the_way() {
    let base = supplied();
    let mut local = base.clone();
    local["steps"][0]["uses"] = json!("custom.tournament");
    let mut incoming = base.clone();
    incoming["version"] = json!(2);
    incoming["steps"].as_array_mut().unwrap().reverse();
    let next = rebase(&base, &local, &incoming).unwrap();
    assert_eq!(next["version"], 2);
    assert_eq!(next["steps"][0], base["steps"][1]);
    assert_eq!(next["steps"][1]["uses"], "custom.tournament");
    assert_eq!(rebase(&base, &base, &incoming).unwrap(), incoming);
    // Both sides came to the same step on their own.
    assert_eq!(rebase(&base, &local, &local).unwrap(), local);

    incoming["steps"][1]["uses"] = json!("custom.other");
    let error = rebase(&base, &local, &incoming).unwrap_err();
    assert_eq!(error, "The part also changed win.");

    // A new step of one side never takes the ID of the other side's step.
    let mut local = base.clone();
    let row = json!({"id":"thanks","uses":"atoll.notify","constants":{"message":"Well done"}});
    local["steps"].as_array_mut().unwrap().push(row.clone());
    let mut incoming = base.clone();
    let next = rebase(&base, &local, &incoming).unwrap();
    assert_eq!(next["steps"][2], row);
    let row = json!({"id":"thanks","uses":"trail.quests.accept"});
    incoming["steps"].as_array_mut().unwrap().push(row);
    let error = rebase(&base, &local, &incoming).unwrap_err();
    assert_eq!(error, "The part now uses the name thanks.");
}
