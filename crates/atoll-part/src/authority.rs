//! What a step needs from the part that names it. Whoever puts a function
//! into a recipe or behind an operation answers for all that it does, so a
//! dependency lends nobody its rights. An inner recipe can lead beyond a
//! direct dependency. Look up its steps in the whole set.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Contribution, Documents, Function, Kind, Manifest,
    recipe::{Recipe, Step},
};

/// Everything that the parts of a set provide, by its name, and the steps
/// that some of them put into the recipes of others.
pub(crate) struct Names<'a> {
    items: BTreeMap<&'a str, (&'a Manifest, &'a Documents, &'a Contribution)>,
    filled: BTreeMap<(&'a str, &'a str), (&'a str, &'a str)>,
}

impl<'a> Names<'a> {
    pub(crate) fn new(parts: impl Iterator<Item = (&'a Manifest, &'a Documents)>) -> Self {
        let (mut items, mut filled) = (BTreeMap::new(), BTreeMap::new());
        for (part, documents) in parts {
            for (_, item) in &part.provide {
                items.insert(item.id.as_str(), (part, documents, item));
            }
            for (_, choice) in &part.replace {
                filled.insert(
                    (choice.recipe.as_str(), choice.step.as_str()),
                    (part.id.as_str(), choice.with.as_str()),
                );
            }
        }
        Self { items, filled }
    }

    /// The part that provides this name.
    pub(crate) fn owner(&self, id: &str) -> Option<&'a str> {
        self.items.get(id).map(|(owner, ..)| owner.id.as_str())
    }

    /// The step that really runs, and the part that put it there.
    fn runs(&self, recipe: &str, step: &'a Step) -> (Option<&'a str>, &'a str) {
        match self.filled.get(&(recipe, step.id.as_str())) {
            Some(&(part, with)) => (Some(part), with),
            None => (None, &step.uses),
        }
    }

    /// Whether a recipe of this part leads to another one. It does not
    /// answer for a step of its own that somebody else has filled.
    pub(crate) fn leads(&self, part: &str, target: &str) -> bool {
        let mut seen = BTreeSet::new();
        let mut open = Vec::new();
        let mut items = self.items.values();
        let recipes = items
            .find(|(owner, ..)| owner.id == part)
            .map(|&(_, documents, _)| &documents.recipes);
        for (id, recipe) in recipes.into_iter().flatten() {
            for step in &recipe.steps {
                match self.runs(id, step) {
                    (Some(other), _) if other != part => {}
                    (_, uses) => open.push(uses),
                }
            }
        }
        while let Some(id) = open.pop() {
            if id == target {
                return true;
            }
            if seen.insert(id)
                && let Some(recipe) = self.recipe(id)
            {
                open.extend(recipe.steps.iter().map(|step| self.runs(id, step).1));
            }
        }
        false
    }

    fn recipe(&self, id: &str) -> Option<&'a Recipe> {
        self.items.get(id)?.1.recipes.get(id)
    }

    /// Say why a part that holds these rights cannot use a step. A name that
    /// nobody provides is reported where the step is declared.
    pub(crate) fn refusal(
        &self,
        part: &str,
        held: &BTreeSet<String>,
        step: &str,
    ) -> Option<String> {
        let host = crate::catalogue().ok()?;
        let mut needs = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut open = vec![step];
        while let Some(id) = open.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(action) = host.get(id) {
                needs.extend(action.right.as_deref());
                continue;
            }
            if let Some(&(owner, documents, _)) = self.items.get(id) {
                if let Some(fact) = documents.facts.get(id) {
                    needs.insert(fact.right.as_str());
                }
                // The steps of its own recipe are judged one by one.
                if let Some(recipe) = documents.recipes.get(id).filter(|_| owner.id != part) {
                    open.extend(recipe.steps.iter().map(|step| self.runs(id, step).1));
                }
                continue;
            }
            let Some((owner, definitions, function)) = self.function(id) else {
                continue;
            };
            if owner.id == part {
                continue;
            }
            match &function.right {
                Some(right) => {
                    needs.insert(right.as_str());
                }
                None if function.private() => {
                    return Some(format!(
                        "{id} works with records, events or payments of {}. Another part can use it only if its author puts a right on it",
                        owner.id
                    ));
                }
                None => {}
            }
            for effect in &function.effects {
                needs.extend(host.get(effect).and_then(|item| item.right.as_deref()));
            }
            for usage in function.facts.values() {
                let id = usage.fact.as_str();
                let fact = self
                    .items
                    .get(id)
                    .and_then(|(_, docs, _)| docs.facts.get(id));
                needs.extend(fact.map(|fact| fact.right.as_str()));
            }
            if !function.accounts.is_empty() {
                needs.insert("money.move");
            }
            if !definitions.is_empty() {
                needs.insert("content.read");
            }
        }
        needs.retain(|right| !held.contains(*right));
        (!needs.is_empty()).then(|| {
            let list = needs.into_iter().collect::<Vec<_>>().join(", ");
            format!(
                "A part needs every right that its steps use. Request {list} in part.toml to use {step}"
            )
        })
    }

    fn function(&self, id: &str) -> Option<(&'a Manifest, &'a Vec<String>, &'a Function)> {
        let (component, name) = id.rsplit_once('.')?;
        let &(owner, _, item) = self.items.get(component)?;
        match &item.kind {
            Kind::Service {
                definitions,
                functions,
            } => Some((owner, definitions, functions.get(name)?)),
            _ => None,
        }
    }
}
