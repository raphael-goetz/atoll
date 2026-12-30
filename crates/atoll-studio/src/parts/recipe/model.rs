//! Keep the author's JSON, including omitted defaults. A step's position is
//! presentation only. Edits and three-way merges address stable IDs.
use std::collections::{BTreeMap, BTreeSet};

use atoll_part::recipe::{Recipe, Signature};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct File {
    pub owner: String,
    pub original: Value,
    pub saved: Value,
    pub signatures: BTreeMap<String, Signature>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

impl File {
    pub(super) fn choices(&self, current: &str) -> impl Iterator<Item = &String> {
        let expected = self.signatures.get(current);
        self.signatures
            .iter()
            .filter_map(move |(name, signature)| (Some(signature) == expected).then_some(name))
    }

    pub(super) fn check(&self, document: &Value) -> Result<Recipe, String> {
        let recipe: Recipe = serde_json::from_value(document.clone())
            .map_err(|_| "This recipe has an unreadable step or connection.".to_owned())?;
        let mut first = None;
        recipe.validate(
            |name| self.signatures.get(name).cloned(),
            &mut |id, reason| {
                first.get_or_insert_with(|| format!("{id} · {reason}."));
            },
        );
        first.map_or(Ok(recipe), Err)
    }

    /// Replay only the user's edits on a newer generation. Recheck even
    /// unchanged names, as the implementation behind them may have changed.
    pub(super) fn rebase(&self, base: &File, local: &Value) -> Result<Value, String> {
        if self.owner != base.owner {
            return Err("Another part now supplies this recipe.".into());
        }
        let mut next = self.saved.clone();
        for list in ["steps", "connections"] {
            let before = rows(&base.saved, list);
            let edited = rows(local, list);
            let current = rows(&self.saved, list);
            for (id, old) in &before {
                let edit = edited.get(id);
                if edit == Some(old) || edit == current.get(id) {
                    continue;
                }
                if current.get(id) != Some(old) {
                    return Err(format!(
                        "The part also changed {id}. Choose which version to keep."
                    ));
                }
                let rows = next[list]
                    .as_array_mut()
                    .ok_or_else(|| format!("Missing {list}."))?;
                if let Some(value) = edit {
                    if let Some(row) = rows.iter_mut().find(|row| row["id"] == *id) {
                        *row = (*value).clone();
                    }
                } else {
                    rows.retain(|row| row["id"] != *id);
                }
            }
            // Added wires have no old row. Preserve their order and never
            // steal a new ID from an unrelated change in the incoming part.
            for row in local[list].as_array().into_iter().flatten() {
                let Some(id) = row["id"].as_str() else {
                    return Err("Missing step or connection ID.".into());
                };
                if before.contains_key(id) || current.get(id) == Some(&row) {
                    continue;
                }
                if current.contains_key(id) {
                    return Err(format!("The part now uses the name {id}."));
                }
                next[list]
                    .as_array_mut()
                    .ok_or_else(|| format!("Missing {list}."))?
                    .push(row.clone());
            }
        }
        self.check(&next)?;
        Ok(next)
    }
}

fn rows<'a>(document: &'a Value, list: &str) -> BTreeMap<&'a str, &'a Value> {
    document[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row["id"].as_str()?, row)))
        .collect()
}

pub(super) fn step<'a>(doc: &'a Value, id: &str) -> Option<&'a Value> {
    doc["steps"].as_array()?.iter().find(|row| row["id"] == id)
}

fn step_mut<'a>(doc: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    doc["steps"]
        .as_array_mut()?
        .iter_mut()
        .find(|row| row["id"] == id)
}

pub(super) fn replace(doc: &mut Value, id: &str, name: String) {
    if let Some(row) = step_mut(doc, id) {
        row["uses"] = Value::String(name);
    }
}

/// A missing successor input stays visible until reconnected. Never silently
/// decide what a removed condition should mean.
pub(super) fn remove(doc: &mut Value, id: &str) {
    let owned = |end: &Value| {
        end.as_str()
            .and_then(|path| path.split_once('.'))
            .is_some_and(|(owner, _)| owner == id)
    };
    if let Some(steps) = doc["steps"].as_array_mut() {
        steps.retain(|row| row["id"] != id);
    }
    if let Some(wires) = doc["connections"].as_array_mut() {
        wires.retain(|row| !owned(&row["from"]) && !owned(&row["to"]));
    }
}

/// Put back one removed step in the author's order. A successor may already
/// have been rewired in the meantime, so restore only unclaimed inputs.
pub(super) fn restore(doc: &mut Value, base: &Value, id: &str) {
    fn insert(doc: &mut Value, base: &Value, list: &str, row: &Value) {
        let Some(rows) = doc[list].as_array_mut() else {
            return;
        };
        let Some(before) = base[list].as_array() else {
            return;
        };
        let next = before
            .iter()
            .skip_while(|item| item["id"] != row["id"])
            .skip(1)
            .find_map(|following| rows.iter().position(|item| item["id"] == following["id"]));
        rows.insert(next.unwrap_or(rows.len()), row.clone());
    }

    let Some(row) = step(base, id) else { return };
    if step(doc, id).is_some() {
        return;
    }
    insert(doc, base, "steps", row);
    for edge in base["connections"].as_array().into_iter().flatten() {
        let Some((from, _)) = edge["from"].as_str().and_then(|path| path.split_once('.')) else {
            continue;
        };
        let Some((to, port)) = edge["to"].as_str().and_then(|path| path.split_once('.')) else {
            continue;
        };
        if from != id && to != id {
            continue;
        }
        if from != "input" && step(doc, from).is_none() {
            continue;
        }
        if to != "output"
            && step(doc, to).is_none_or(|target| target["constants"].get(port).is_some())
        {
            continue;
        }
        if doc["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|other| other["to"] == edge["to"] || other["id"] == edge["id"])
        {
            continue;
        }
        insert(doc, base, "connections", edge);
    }
}

pub(super) enum Input {
    Wire(String),
    Constant(Value),
}

/// Changing a source preserves the wire's identity. A switch between a
/// constant and a wire must never leave two sources feeding one input.
pub(super) fn connect(doc: &mut Value, id: &str, port: &str, input: Input) {
    let target = format!("{id}.{port}");
    if let Some(row) = step_mut(doc, id) {
        match &input {
            Input::Constant(value) => row["constants"][port] = value.clone(),
            Input::Wire(_) => {
                if let Some(constants) = row["constants"].as_object_mut() {
                    constants.remove(port);
                }
            }
        }
    }
    let Some(wires) = doc["connections"].as_array_mut() else {
        return;
    };
    match input {
        Input::Wire(from) => {
            if let Some(wire) = wires.iter_mut().find(|row| row["to"] == target) {
                wire["from"] = Value::String(from);
            } else {
                let ids: BTreeSet<_> = wires.iter().filter_map(|w| w["id"].as_str()).collect();
                if let Some(id) = (1..=ids.len() + 1)
                    .map(|i| format!("wire_{i}"))
                    .find(|id| !ids.contains(id.as_str()))
                {
                    wires.push(json!({"id":id, "from":from, "to":target}));
                }
            }
        }
        Input::Constant(_) => wires.retain(|row| row["to"] != target),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_part::recipe::Execution;

    fn file() -> File {
        let original: Value = serde_json::from_str(include_str!(
            "../../../../../examples/parts/beacon-quests/recipes/advance.json"
        ))
        .unwrap();
        let event: (String, String) = ("event".into(), "atoll.delivery".into());
        let decision: (String, String) = ("eligible".into(), "atoll.boolean".into());
        let condition = Signature {
            scope: Execution::Network,
            inputs: BTreeMap::from([event.clone()]),
            outputs: BTreeMap::from([decision.clone()]),
        };
        let action = Signature {
            scope: Execution::Network,
            inputs: BTreeMap::from([event, decision]),
            outputs: BTreeMap::from([("result".into(), "atoll.proposal".into())]),
        };
        File {
            owner: "trail.beacon_quests".into(),
            saved: original.clone(),
            original,
            signatures: BTreeMap::from([
                ("trail.qualify".into(), condition.clone()),
                ("custom.tournament".into(), condition),
                ("trail.quests.advance".into(), action),
            ]),
            labels: BTreeMap::new(),
        }
    }

    #[test]
    fn one_condition_changes_only_its_implementation_even_after_a_reorder() {
        let base = file();
        let mut local = base.saved.clone();
        assert_eq!(base.choices("trail.qualify").count(), 2);
        replace(&mut local, "win", "custom.tournament".into());
        base.check(&local).unwrap();
        let mut expected = base.saved.clone();
        expected["steps"][0]["uses"] = json!("custom.tournament");
        assert_eq!(
            serde_json::to_vec(&expected).unwrap(),
            serde_json::to_vec(&local).unwrap()
        );
        let mut update = base.clone();
        update.saved["steps"].as_array_mut().unwrap().reverse();
        update.saved["version"] = json!(2);
        let merged = update.rebase(&base, &local).unwrap();
        assert_eq!(merged["version"], 2);
        assert_eq!(merged["steps"][1], local["steps"][0]);
        assert_eq!(merged["connections"], base.saved["connections"]);
        update.saved["steps"][1]["uses"] = json!("custom.other");
        assert!(update.rebase(&base, &local).unwrap_err().contains("win"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn changing_the_mounted_condition_submits_the_authors_document() {
        use super::super::{Draft, StepEditor};
        use dioxus::prelude::*;
        use std::{cell::RefCell, rc::Rc};

        fn page() -> Element {
            let result = use_context::<Rc<RefCell<Value>>>();
            let draft = use_signal(|| {
                let mut file = file();
                file.labels.insert(
                    "trail.qualify".into(),
                    "Check that the player won on this map.".into(),
                );
                file.labels.insert(
                    "custom.tournament".into(),
                    "Count only tournament wins.".into(),
                );
                Draft::open(8, Rc::new(file))
            });
            let change = draft.read().request("trail.advance", true).unwrap();
            *result.borrow_mut() = change.input;
            rsx! { atoll_ui::page::StepList { label:"Recipe steps",
                StepEditor { id:"win", number:1, draft, disabled:false, whole:true }
                StepEditor { id:"advance", number:2, draft, disabled:false, whole:true }
            } }
        }
        let candidate = Rc::new(RefCell::new(Value::Null));
        let mut dom = VirtualDom::new(page).with_root_context(candidate.clone());
        dom.rebuild_in_place();
        let mut expected = file().original;
        assert_eq!(candidate.borrow()["document"], expected);
        assert!(dioxus::ssr::render(&dom).contains("Check that the player won on this map."));
        crate::route_tests::interact(&mut dom, "step-win-kind", Some("custom.tournament"));
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Changed here") && html.contains("Use original step"));
        expected["steps"][0]["uses"] = json!("custom.tournament");
        assert_eq!(
            serde_json::to_vec(&candidate.borrow()["document"]).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        crate::route_tests::interact(&mut dom, "step-win-kind", Some("trail.qualify"));
        assert_eq!(candidate.borrow()["document"], file().original);
    }

    #[test]
    fn restoring_a_removed_step_never_overwrites_a_new_source() {
        let file = file();
        let mut local = file.saved.clone();
        remove(&mut local, "win");
        restore(&mut local, &file.saved, "win");
        assert_eq!(local, file.saved);
        remove(&mut local, "win");
        connect(
            &mut local,
            "advance",
            "eligible",
            Input::Constant(json!(false)),
        );
        restore(&mut local, &file.saved, "win");
        assert_eq!(local["steps"][1]["constants"]["eligible"], false);
        assert!(
            local["connections"]
                .as_array()
                .unwrap()
                .iter()
                .all(|wire| wire["to"] != "advance.eligible")
        );
        file.check(&local).unwrap();
    }

    #[test]
    fn removed_condition_needs_a_decision_and_handles_cannot_be_forged() {
        let file = file();
        let mut local = file.saved.clone();
        remove(&mut local, "win");
        assert!(file.check(&local).unwrap_err().contains("advance.eligible"));
        connect(
            &mut local,
            "advance",
            "eligible",
            Input::Constant(json!(true)),
        );
        file.check(&local).unwrap();
        connect(
            &mut local,
            "advance",
            "event",
            Input::Constant(json!("event")),
        );
        assert!(file.check(&local).is_err());
        connect(
            &mut local,
            "advance",
            "event",
            Input::Wire("input.event".into()),
        );
        file.check(&local).unwrap();
        assert_eq!(file.rebase(&file, &local).unwrap(), local);
    }
}
