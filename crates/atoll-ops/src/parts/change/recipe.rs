//! An operator's own version of a recipe. The folder keeps the supplied
//! document. An update replays the differences by step and connection ID, or
//! says which of them is in the way.

use atoll_part::{
    Manifest,
    recipe::{Recipe, rebase},
};
use atoll_store::Store;
use serde_json::Value;

use super::*;

// Every call of a part reads the installed set, and with it these documents.
const MAX_BYTES: usize = 1024 * 1024;
// Nobody reviews a longer list. The first lines and the total remain.
const MAX_LINES: usize = 64;
const MAX_VALUE: usize = 120;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveInput {
    /// Part that owns the recipe.
    pub(super) id: String,
    recipe: String,
    /// Generation of the version that you changed, from part.studio.get.
    generation: u64,
    /// The complete recipe. Change its steps and connections only. The
    /// original document from part.studio.get removes your version.
    #[schemars(with = "Recipe")]
    document: Value,
}

/// Name another implementation for some of the steps.
pub(in crate::parts) fn fill(document: &mut Value, uses: &BTreeMap<String, String>) {
    let steps = document.get_mut("steps").and_then(Value::as_array_mut);
    for step in steps.into_iter().flatten() {
        if let Some(name) = step["id"].as_str().and_then(|id| uses.get(id)) {
            step["uses"] = json!(name);
        }
    }
}

fn typed(document: &Value) -> Result<Recipe, ApiError> {
    Recipe::deserialize(document)
        .map_err(|_| invalid("This recipe has an unreadable step or connection"))
}

pub(super) fn save(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    previous: &InstalledSet,
    part: &mut InstalledPart,
    input: &SaveInput,
    changes: &mut Changes,
) -> Result<(), ApiError> {
    if input.generation != previous.generation {
        return Err(changed());
    }
    let name = &input.recipe;
    owns(part, name)?;
    let mut after = typed(&input.document)?;
    let supplied = active::supplied(store, tx, network, part, name)?;
    let mut before = part.recipes.get(name).unwrap_or(&supplied).clone();
    if let Some(choices) = part.choices.get(name) {
        fill(&mut before, choices);
    }
    let before = typed(&before)?;
    // The caller saw the recipe that another folder puts into a step. That
    // folder keeps doing so. Save what lies below, for the day it is removed.
    let mut below = BTreeMap::new();
    for (id, (owner, with)) in active::filled(store, tx, network, previous, name)? {
        let old = before.steps.iter().find(|step| step.id == id);
        let new = after.steps.iter_mut().find(|step| step.id == id);
        match (old, new) {
            (Some(old), Some(new)) if new.uses == with => {
                new.uses.clone_from(&old.uses);
                below.insert(id, old.uses.clone());
            }
            _ => changes.blocked.push(format!(
                "{owner} puts {with} into the step {id} of {name}. Keep this step as it is, or remove {owner} first"
            )),
        }
    }
    if after == before {
        return Err(invalid("This recipe is saved like this already"));
    }
    changes.saves_recipe = true;
    changes.recipe(name, &before, &after);
    // The document names the implementation of every step.
    part.choices.remove(name);
    if after == typed(&supplied)? {
        part.recipes.remove(name);
    } else {
        let mut document = input.document.clone();
        fill(&mut document, &below);
        part.recipes.insert(name.clone(), document);
    }
    Ok(())
}

/// Back to the recipes of the folder, also while the part does not run. The
/// own ones are gone after this, so the review says what they did.
pub(super) fn reset(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    part: &mut InstalledPart,
    changes: &mut Changes,
) -> Result<(), ApiError> {
    let recipes = std::mem::take(&mut part.recipes);
    let choices = std::mem::take(&mut part.choices);
    if recipes.is_empty() && choices.is_empty() {
        return Err(invalid("This part runs the recipes that it came with"));
    }
    for (name, own) in &recipes {
        changes.notices.push(format!(
            "Your version of {name} is deleted, and Atoll keeps no copy."
        ));
        // Without its files there is nothing to compare with.
        let supplied = active::supplied(store, tx, network, part, name);
        if let Ok(before) = typed(own)
            && let Ok(after) = supplied.and_then(|document| typed(&document))
        {
            changes.recipe(name, &before, &after);
        }
    }
    Ok(())
}

pub(super) fn check_size(set: &InstalledSet) -> Result<(), ApiError> {
    let documents = set.parts.values().flat_map(|part| part.recipes.values());
    let total = documents
        .map(|document| document.to_string().len())
        .sum::<usize>();
    if total > MAX_BYTES {
        return Err(invalid(
            "Your own recipes in this network take up more than 1 MiB. Go back to an original recipe first",
        ));
    }
    Ok(())
}

/// Own versions on top of a new folder, with a sentence about each that
/// does not fit. Such a version stays as it is, and the review ends there.
pub(super) fn carry(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    old: &InstalledPart,
    manifest: &Manifest,
    files: &active::Files,
) -> Result<(BTreeMap<String, Value>, Vec<String>), ApiError> {
    let mut kept = BTreeMap::new();
    let mut conflicts = Vec::new();
    for (name, own) in &old.recipes {
        let file = manifest
            .provide
            .iter()
            .find(|(_, item)| item.id == *name)
            .and_then(|(_, item)| files.get(&item.file));
        let mut next = own.clone();
        if let Some(file) = file {
            // The check of the folder names the line of an unreadable file.
            if let Ok(incoming) = serde_json::from_slice::<Value>(file) {
                // Without a readable original there is nothing to compare.
                // Your version then has to fit the new folder as it is.
                let merged = match active::supplied(store, tx, network, old, name) {
                    Ok(base) => rebase(&base, own, &incoming),
                    Err(_) => Ok(own.clone()),
                };
                match merged {
                    Ok(document) if document == incoming => continue,
                    Ok(document) => next = document,
                    Err(reason) => conflicts.push(format!(
                        "{reason} Go back to the original of {name} before you update"
                    )),
                }
            }
        } else {
            conflicts.push(format!(
                "The new version has no recipe {name}. Go back to its original before you update"
            ));
        }
        kept.insert(name.clone(), next);
    }
    Ok((kept, conflicts))
}

fn short(value: &Value) -> String {
    let mut text = value.to_string();
    if text.len() > MAX_VALUE {
        text.truncate(text.floor_char_boundary(MAX_VALUE));
        text.push('…');
    }
    text
}

impl Changes {
    fn recipe(&mut self, name: &str, before: &Recipe, after: &Recipe) {
        let mut lines = Vec::new();
        for step in &after.steps {
            let id = &step.id;
            let old = before.steps.iter().find(|old| old.id == *id);
            match old {
                None => self
                    .added
                    .push(format!("step {id} in {name}, using {}", step.uses)),
                Some(old) if old.uses != step.uses => {
                    lines.push(format!("{name} step {id} uses {}", step.uses));
                }
                Some(_) => {}
            }
            for (input, value) in &step.constants {
                if old.and_then(|old| old.constants.get(input)) != Some(value) {
                    let value = short(value);
                    lines.push(format!("{name} step {id} gets {value} as {input}"));
                }
            }
        }
        for old in &before.steps {
            if after.steps.iter().all(|step| step.id != old.id) {
                self.removed.push(format!("step {} in {name}", old.id));
            }
        }
        // Each input keeps exactly one source, so a lost wire always shows
        // up as a new one, a fixed value or a removed step.
        for wire in &after.connections {
            let known = before
                .connections
                .iter()
                .any(|old| old.from == wire.from && old.to == wire.to);
            if !known {
                lines.push(format!("{name} takes {} from {}", wire.to, wire.from));
            }
        }
        if lines.is_empty() && self.added.is_empty() && self.removed.is_empty() {
            lines.push(format!("{name} has the same steps, arranged differently"));
        }
        if lines.len() > MAX_LINES {
            let more = lines.len() - MAX_LINES;
            lines.truncate(MAX_LINES);
            lines.push(format!("{more} more changes in {name}"));
        }
        self.changed.extend(lines);
    }
}
