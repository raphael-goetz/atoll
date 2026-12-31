//! Bind uses to declarations in the caller's scope. A replacement has to
//! match the original step, even if a different part supplies that step.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{Files, Scope, issue, records};
use crate::{
    Documents, Draft, HostKind, Kind, Manifest, Problem, Problems, Risk, name,
    recipe::{Execution, Ports, Recipe, Signature, Subscription},
};

fn declared(owner: &Manifest, docs: &Documents, id: &str) -> Option<Signature> {
    if let Some(recipe) = docs.recipes.get(id) {
        return recipe.on.is_none().then(|| Signature {
            scope: recipe.scope,
            inputs: recipe.inputs.clone(),
            outputs: recipe.outputs.clone(),
        });
    }
    if let Some(fact) = docs.facts.get(id) {
        return records::fact_signature(fact, owner, docs);
    }
    let (component, function) = id.rsplit_once('.')?;
    let item = owner
        .provide
        .iter()
        .find(|(_, item)| item.id == component)?;
    let (scope, functions) = match &item.1.kind {
        Kind::Service { functions, .. } => (Execution::Network, functions),
        Kind::Game {
            functions,
            start,
            end,
            ..
        } if start != function && end != function => (Execution::Match, functions),
        _ => return None,
    };
    let f = functions.get(function)?;
    Some(Signature {
        scope,
        inputs: f.inputs.clone(),
        outputs: f.outputs.clone(),
    })
}

fn ports(schema: &Value) -> Option<Ports> {
    schema["properties"]
        .as_object()?
        .iter()
        .map(|(id, field)| Some((id.clone(), field["x-atoll-type"].as_str()?.to_owned())))
        .collect()
}

fn action(item: &crate::HostItem) -> Option<Signature> {
    (item.kind == HostKind::Action).then_some(())?;
    Some(Signature {
        scope: Execution::Network,
        inputs: ports(&item.input)?,
        outputs: ports(&item.output)?,
    })
}

/// Every name that a recipe can use as a step, with its ports. The owners
/// are the part of the recipe and its direct dependencies.
pub(crate) fn steps<'a>(
    owners: impl Iterator<Item = (&'a Manifest, &'a Documents)>,
    rights: &BTreeSet<String>,
) -> BTreeMap<String, Signature> {
    let mut steps = BTreeMap::new();
    for (part, docs) in owners {
        let functions = part.provide.iter().flat_map(|(_, item)| {
            let functions = match &item.kind {
                Kind::Service { functions, .. } | Kind::Game { functions, .. } => Some(functions),
                _ => None,
            };
            functions
                .into_iter()
                .flat_map(|map| map.keys())
                .map(move |name| format!("{}.{name}", item.id))
        });
        let named = docs.recipes.keys().chain(docs.facts.keys()).cloned();
        for id in named.chain(functions) {
            if let Some(signature) = declared(part, docs, &id) {
                steps.insert(id, signature);
            }
        }
    }
    for (id, item) in crate::catalogue().ok().into_iter().flatten() {
        if item
            .right
            .as_ref()
            .is_none_or(|right| rights.contains(right))
            && let Some(signature) = action(item)
        {
            steps.insert(id.clone(), signature);
        }
    }
    steps
}

/// The ports of one step, whichever part of the set supplies it.
pub(crate) fn step<'a>(
    mut owners: impl Iterator<Item = (&'a Manifest, &'a Documents)>,
    id: &str,
) -> Option<Signature> {
    owners
        .find_map(|(part, docs)| declared(part, docs, id))
        .or_else(|| action(crate::catalogue().ok()?.get(id)?))
}

impl Scope<'_> {
    fn step(&self, id: &str) -> Option<Signature> {
        self.owners()
            .find_map(|(part, docs)| declared(part, docs, id))
            .or_else(|| action(self.host_item(id)?))
    }

    /// Why this part cannot use a step that exists.
    fn refusal(&self, step: &str) -> Option<String> {
        self.names.refusal(&self.part.id, &self.part.rights, step)
    }

    fn event(&self, on: &Subscription) -> bool {
        self.host_item(&on.event).is_some_and(|h| h.kind==HostKind::Event && h.version==on.version) ||
        self.owners().any(|(m,docs)|{
            m.provide.iter().any(|(_,item)|item.id==on.event && matches!(&item.kind,Kind::Event{right} if self.part.rights.contains(right))) &&
            docs.definitions.get(&on.event).is_some_and(|d|d.version==on.version)
        })
    }

    fn valid_ports(&self, ports: &Ports) -> bool {
        ports.len() <= 128
            && ports.iter().all(|(port, ty)| {
                name(port)
                    && (self.content(ty)
                        || self
                            .host_item(ty)
                            .is_some_and(|h| h.kind == HostKind::Value))
            })
    }

    fn recipe(&self, id: &str) -> Option<&Recipe> {
        self.owners().find_map(|(_, docs)| docs.recipes.get(id))
    }

    fn replacements(&self, dependencies: &[&Draft], errors: &mut Problems) {
        for (line, change) in &self.part.replace {
            let Some(recipe) = self.recipe(&change.recipe) else {
                errors.push(Problem::manifest(
                    *line,
                    format!(
                        "Recipe {} is missing. Reset the choice for step {} before updating",
                        change.recipe, change.step
                    ),
                ));
                continue;
            };
            let Some(s) = recipe.steps.iter().find(|s| s.id == change.step) else {
                errors.push(Problem::manifest(
                    *line,
                    format!(
                        "Step {}.{} is missing. Reset its replacement before updating",
                        change.recipe, change.step
                    ),
                ));
                continue;
            };
            let original = {
                // The original owner already authorized its step. Comparing
                // the interface does not grant that action to the replacement.
                self.step(&s.uses)
                    .or_else(|| self.host.get(&s.uses).and_then(action))
                    .or_else(|| {
                        dependencies
                            .iter()
                            .find_map(|d| declared(&d.manifest, &d.documents, &s.uses))
                    })
            };
            let substitute = self
                .recipe(&change.with)
                .and_then(|_| self.step(&change.with));
            if original.is_none() || original != substitute {
                errors.push(Problem::manifest(
                    *line,
                    format!(
                        "Use an unsubscribed recipe for {} that matches the scope, named inputs and outputs of {}.{}",
                        change.with, change.recipe, change.step
                    ),
                ));
            } else if let Some(message) = self.refusal(&change.with) {
                errors.push(Problem::manifest(*line, message));
            } else {
                // Whoever uses the recipe runs the new step too. Its owner
                // agreed to the old one only and does not answer for this.
                let owner = self.names.owner(&change.recipe);
                let mut users = dependencies.iter().filter(|user| {
                    let user = user.manifest.id.as_str();
                    owner != Some(user) && self.names.leads(user, &change.recipe)
                });
                let refused = users.find_map(|user| {
                    let part = &user.manifest;
                    let message = self.names.refusal(&part.id, &part.rights, &change.with)?;
                    Some(format!("{} uses {}. {message}", part.id, change.recipe))
                });
                if let Some(message) = refused {
                    errors.push(Problem::manifest(*line, message));
                }
            }
        }
    }
}

// Operation schemas can further restrict a port (for example to a positive
// integer). They cannot silently add inputs or change a port's wire type.
/// Atoll hands these events to webhooks only. A recipe on one would never run.
fn outbound(event: &str) -> bool {
    !event.starts_with("atoll.")
        && crate::catalogue()
            .is_ok_and(|host| host.get(event).is_some_and(|h| h.kind == HostKind::Event))
}

fn fits(schema: &Value, ports: &Ports, paged: bool) -> bool {
    let Some(fields) = schema["properties"].as_object() else {
        return false;
    };
    let required = schema["required"].as_array();
    schema["type"] == "object"
        && required.is_none_or(|keys| {
            keys.iter()
                .all(|k| k.as_str().is_some_and(|key| ports.contains_key(key)))
        })
        && fields.iter().all(|(k, field)| {
            ports.contains_key(k) || (paged && k == "cursor" && field["type"] == "string")
        })
        && ports.iter().all(|(port, ty)| {
            if !required.is_some_and(|names| names.iter().any(|name| name == port)) {
                return false;
            }
            let Some(field) = fields.get(port) else {
                return false;
            };
            let kind = &field["type"];
            let matches = |expected: &str| {
                kind == expected
                    || kind.as_array().is_some_and(|a| {
                        a.iter().any(|t| t == expected)
                            && a.iter().all(|t| t == expected || t == "null")
                    })
            };
            field.get("x-atoll-type").is_none_or(|t| t == ty)
                && match ty.as_str() {
                    "atoll.number" => matches("number") || matches("integer"),
                    "atoll.time" => matches("integer"),
                    "atoll.boolean" => matches("boolean"),
                    "atoll.list" => matches("array"),
                    "atoll.delivery" | "atoll.proposal" => false,
                    _ => matches("string"),
                }
        })
}

pub(super) fn check(
    ctx: &Scope<'_>,
    dependencies: &[&Draft],
    files: &Files,
    errors: &mut Problems,
) {
    for (line, item) in &ctx.part.provide {
        if errors.full() {
            break;
        }
        let id = &item.id;
        if let Kind::Service { functions, .. } | Kind::Game { functions, .. } = &item.kind {
            let mut problem = |message: String| errors.push(Problem::manifest(*line, message));
            if let Kind::Game {
                capabilities,
                start,
                end,
                ..
            } = &item.kind
            {
                if start == end
                    || [start, end]
                        .iter()
                        .filter_map(|k| functions.get(*k))
                        .any(|f| !f.inputs.is_empty() || !f.outputs.is_empty())
                {
                    problem(format!(
                        "Give {id} distinct start and end functions without ports"
                    ));
                }
                for cap in capabilities {
                    if ctx
                        .host_item(cap)
                        .is_none_or(|h| h.kind != HostKind::Capability)
                    {
                        problem(format!(
                            "Choose a declared match capability instead of {cap}"
                        ));
                    }
                }
            }
            if let Kind::Service { definitions, .. } = &item.kind
                && !definitions.is_empty()
                && !ctx.part.rights.contains("content.read")
            {
                problem(format!(
                    "Request content.read to hand published entries to {id}"
                ));
            }
            for (method, f) in functions {
                if !ctx.valid_ports(&f.inputs) || !ctx.valid_ports(&f.outputs) {
                    problem(format!(
                        "Use up to 128 named inputs and outputs with declared types for {id}.{method}"
                    ));
                }
                if matches!(item.kind, Kind::Game { .. })
                    && (!f.reads.is_empty()
                        || !f.accounts.is_empty()
                        || !f.effects.is_empty()
                        || !f.facts.is_empty()
                        || f.right.is_some())
                {
                    problem(format!(
                        "Use match capabilities in {id}.{method}. Network records and proposals belong to a service"
                    ));
                }
                for effect in &f.effects {
                    if ctx
                        .host_item(effect)
                        .is_none_or(|h| !matches!(h.kind, HostKind::Effect | HostKind::Action))
                    {
                        problem(format!(
                            "Choose a declared effect and request its right for {id}.{method} ({effect})"
                        ));
                    }
                }
            }
        }
        let Some(data) = files.get(&item.file) else {
            continue;
        };
        let mut report = issue(item, data, errors);
        if let Some(op) = ctx.local.operations.get(id) {
            if let Some(f) = ctx.function(&op.uses) {
                if op.risk == Risk::Read && !f.effects.is_empty() {
                    report(
                        "risk",
                        "Bind a read operation to a function without effects",
                    );
                }
                let paged = f.reads.values().any(|r| r.limit.is_some());
                if !fits(&op.input, &f.inputs, paged) || !fits(&op.output, &f.outputs, false) {
                    report(
                        "uses",
                        "Match the named inputs and outputs of the operation to its function",
                    );
                } else {
                    ctx.about(op, f, &mut report);
                }
                if let Some(message) = ctx.refusal(&op.uses) {
                    report(&op.uses, &message);
                }
            } else {
                report(
                    "uses",
                    &format!(
                        "Declare the service function {} here or in a direct dependency",
                        op.uses
                    ),
                );
            }
        }
        if let Some(recipe) = ctx.local.recipes.get(id) {
            if !ctx.valid_ports(&recipe.inputs) || !ctx.valid_ports(&recipe.outputs) {
                report(
                    "inputs",
                    "Use up to 128 named inputs and outputs with declared types",
                );
            }
            if let Some(settings) = &recipe.settings
                && !ctx.content(settings)
            {
                report(settings, "Choose a declared settings type");
            }
            if let Some(on) = &recipe.on {
                if outbound(&on.event) {
                    report(
                        &on.event,
                        &format!(
                            "Choose another event. {} goes to webhooks only and cannot start a recipe yet",
                            on.event
                        ),
                    );
                } else if !ctx.event(on) || recipe.scope == Execution::Match {
                    report(
                        &on.event,
                        &format!(
                            "Declare the network event {} at version {} and request its read right",
                            on.event, on.version
                        ),
                    );
                }
            }
            if let Some(on) = &recipe.on {
                match &on.word {
                    None if on.event == crate::CLICK => report(
                        &on.event,
                        "Name the declared word of the clicks that start this recipe",
                    ),
                    Some(_) if on.event != crate::CLICK => report(
                        "word",
                        "Only clicks carry a word. Remove it from this event",
                    ),
                    Some(word) if !ctx.word(word, None) => report(
                        "word",
                        &format!("Declare the word {word} here or in a direct dependency"),
                    ),
                    _ => {}
                }
            }
            recipe.validate(|name| ctx.step(name), &mut report);
            let steps: BTreeSet<_> = recipe.steps.iter().map(|step| &step.uses).collect();
            for step in steps.into_iter().filter(|step| ctx.step(step).is_some()) {
                if let Some(message) = ctx.refusal(step) {
                    report(step, &message);
                }
            }
        }
    }
    for (line, word) in &ctx.part.words {
        if !ctx.local.recipes.values().any(|recipe| {
            recipe
                .on
                .as_ref()
                .is_some_and(|on| on.word.as_ref() == Some(&word.name))
        }) {
            errors.push(Problem::manifest(
                *line,
                format!(
                    "Nothing happens on {} yet. Add a recipe that starts with this word",
                    word.name
                ),
            ));
        }
    }
    ctx.replacements(dependencies, errors);
}
