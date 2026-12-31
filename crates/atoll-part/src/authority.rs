//! What a step needs from the part that names it. Whoever puts a function
//! into a recipe or behind an operation answers for all that it does, so a
//! dependency lends nobody its rights. An inner recipe can lead beyond a
//! direct dependency. Look up its steps in the whole set.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Contribution, Documents, Function, Kind, Manifest};

/// Everything that the parts of a set provide, by its name.
pub(crate) struct Names<'a>(BTreeMap<&'a str, (&'a Manifest, &'a Documents, &'a Contribution)>);

impl<'a> Names<'a> {
    pub(crate) fn new(parts: impl Iterator<Item = (&'a Manifest, &'a Documents)>) -> Self {
        let items = parts.flat_map(|(part, documents)| {
            let items = part.provide.iter();
            items.map(move |(_, item)| (item.id.as_str(), (part, documents, item)))
        });
        Self(items.collect())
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
            if let Some(&(owner, documents, _)) = self.0.get(id) {
                if let Some(fact) = documents.facts.get(id) {
                    needs.insert(fact.right.as_str());
                }
                // The steps of its own recipe are judged one by one.
                if let Some(recipe) = documents.recipes.get(id).filter(|_| owner.id != part) {
                    open.extend(recipe.steps.iter().map(|step| {
                        let mut choices = owner.replace.iter().map(|(_, choice)| choice);
                        choices
                            .find(|choice| choice.recipe == id && choice.step == step.id)
                            .map_or(step.uses.as_str(), |choice| choice.with.as_str())
                    }));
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
                let fact = self.0.get(id).and_then(|(_, docs, _)| docs.facts.get(id));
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
        let &(owner, _, item) = self.0.get(component)?;
        match &item.kind {
            Kind::Service {
                definitions,
                functions,
            } => Some((owner, definitions, functions.get(name)?)),
            _ => None,
        }
    }
}
