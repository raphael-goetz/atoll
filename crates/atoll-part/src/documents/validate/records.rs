//! Record selection is a contract with the host. A function can address
//! its own state or ask for an authorized projection of someone else's.

use std::collections::BTreeSet;

use crate::{
    Definition, Documents, Fact, FactUse, Function, Key, KeyKind, Kind, Manifest, Problem,
    Problems, Read, Risk, name,
    recipe::{Execution, Ports, Signature},
};

fn state_key<'a>(owner: &'a Manifest, state: &str) -> Option<&'a [Key]> {
    owner.provide.iter().find_map(|(_, item)| match &item.kind {
        Kind::State { key, .. } if item.id == state => Some(key.as_slice()),
        _ => None,
    })
}

fn key_type(key: &Key) -> Option<&str> {
    Some(match key.kind {
        KeyKind::Entry => key.definition.as_deref()?,
        KeyKind::Number => "atoll.number",
        KeyKind::Player => "atoll.player",
        KeyKind::Text => "atoll.text",
    })
}

// A projection and a cutoff select a single scalar, never every array member.
fn scalar<'a>(definition: &'a Definition, path: &str) -> Option<&'a str> {
    if path.split('/').any(|p| p == "*") {
        return None;
    }
    definition.field(path)?["type"].as_str()
}

pub(super) fn fact_signature(fact: &Fact, owner: &Manifest, docs: &Documents) -> Option<Signature> {
    let key = state_key(owner, &fact.state)?;
    let inputs = key
        .iter()
        .map(|k| Some((k.name.clone(), key_type(k)?.to_owned())))
        .collect::<Option<Ports>>()?;
    let definition = docs.definitions.get(&fact.state)?;
    let kind = scalar(definition, &fact.field)?;
    let output = match kind {
        "string" if definition.players.contains(&fact.field) => "atoll.player",
        "string" => definition
            .references
            .get(&fact.field)
            .map_or("atoll.text", String::as_str),
        "boolean" => "atoll.boolean",
        "integer" | "number" => "atoll.number",
        _ => return None,
    };
    let value = if let Some(expected) = &fact.equals {
        let matches = match kind {
            "string" => expected.is_string(),
            "boolean" => expected.is_boolean(),
            "integer" => expected.is_i64() || expected.is_u64(),
            "number" => expected.is_number(),
            _ => false,
        };
        if !matches {
            return None;
        }
        "atoll.boolean"
    } else {
        output
    };
    Some(Signature {
        scope: Execution::Network,
        inputs,
        outputs: Ports::from([("value".into(), value.into())]),
    })
}

fn bound(key: &Key, source: &str, inputs: &Ports) -> bool {
    let event = inputs.get("event").is_some_and(|ty| ty == "atoll.delivery");
    match source {
        "subject" | "caller" => key.kind == KeyKind::Player,
        "event.subject" => event && key.kind == KeyKind::Player,
        "event.entry" => event && key.kind == KeyKind::Entry,
        _ => match source.strip_prefix("event.body.") {
            Some(field) => event && name(field),
            None => inputs
                .get(source)
                .is_some_and(|ty| Some(ty.as_str()) == key_type(key)),
        },
    }
}

// Maps don't preserve the author's declaration order. Match their names
// against the first N columns of the state index, never a sorted key map.
fn bindings(keys: &[Key], values: &Ports, inputs: &Ports) -> bool {
    keys.len() == values.len()
        && keys.iter().all(|k| {
            values
                .get(&k.name)
                .is_some_and(|source| bound(k, source, inputs))
        })
}

impl super::Scope<'_> {
    pub(super) fn function(&self, id: &str) -> Option<&Function> {
        let (component, function) = id.rsplit_once('.')?;
        self.owners()
            .flat_map(|(part, _)| &part.provide)
            .find_map(|(_, item)| match &item.kind {
                Kind::Service { functions, .. } if item.id == component => functions.get(function),
                _ => None,
            })
    }

    fn fact(&self, id: &str) -> Option<(&Manifest, &Documents, &Fact)> {
        self.owners()
            .find_map(|(owner, docs)| Some((owner, docs, docs.facts.get(id)?)))
    }

    fn read(&self, read: &Read, inputs: &Ports) -> Result<(), &'static str> {
        let key = state_key(self.part, &read.state).ok_or("Select state owned by this part")?;
        let n = read.key.len();
        if n > key.len() || !bindings(&key[..n], &read.key, inputs) {
            return Err("Bind the key in declaration order to inputs of the matching types");
        }
        match (n == key.len(), read.limit) {
            (true, None) | (false, Some(1..=256)) => {}
            (true, Some(_)) => return Err("Omit the page limit when selecting one record"),
            (false, _) => return Err("Set a page limit from 1 to 256 for a key prefix"),
        }
        if let Some(deadline) = &read.cutoff {
            let family = key[..n]
                .iter()
                .find(|k| k.name == deadline.entry && k.kind == KeyKind::Entry)
                .and_then(|k| k.definition.as_deref())
                .ok_or("Bind the pinned entry key that supplies the cutoff")?;
            let ty = self
                .owners()
                .find_map(|(_, docs)| docs.definitions.get(family));
            if ty.and_then(|t| scalar(t, &deadline.field)) != Some("integer") {
                return Err("Choose an integer cutoff in UTC milliseconds on the pinned entry");
            }
        }
        Ok(())
    }

    fn require(
        &self,
        usage: &FactUse,
        inputs: &Ports,
        authorize: bool,
    ) -> Result<(), &'static str> {
        let (owner, docs, fact) = self
            .fact(&usage.fact)
            .ok_or("Name a fact from this part or a direct dependency")?;
        if !self.part.rights.contains(&fact.right) {
            return Err("Request the fact's read right in this part");
        }
        let key =
            state_key(owner, &fact.state).ok_or("Choose a fact backed by its owner's state")?;
        if !bindings(key, &usage.key, inputs) {
            return Err("Bind the complete fact key to inputs of the matching types");
        }
        if authorize {
            let predicate = fact_signature(fact, owner, docs).is_some_and(|s| {
                s.outputs
                    .get("value")
                    .is_some_and(|ty| ty == "atoll.boolean")
            });
            if !predicate
                || !key.iter().any(|k| k.kind == KeyKind::Player)
                || key.iter().any(|k| {
                    k.kind == KeyKind::Player
                        && usage.key.get(&k.name).is_none_or(|v| v != "caller")
                })
            {
                return Err(
                    "Require a boolean fact with every player key bound to the authenticated caller",
                );
            }
        }
        Ok(())
    }

    fn selections(&self, id: &str, function: &Function, mut report: impl FnMut(&str, &str)) {
        let mut exact = BTreeSet::new();
        let mut pages = 0;
        for (alias, read) in &function.reads {
            if !name(alias) {
                report("reads", "Give each record read a short name");
                continue;
            }
            if let Err(message) = self.read(read, &function.inputs) {
                report(alias, message);
            } else if read.limit.is_none() {
                exact.insert(alias.as_str());
            } else {
                pages += 1;
            }
        }
        if pages > 1 {
            report("reads", "Select at most one page of records per delivery");
        }
        if pages > 0
            && (!function.effects.is_empty()
                || !self
                    .local
                    .operations
                    .values()
                    .any(|op| op.uses == id && op.risk == Risk::Read))
        {
            report(
                "reads",
                "Use a bounded page only in a read operation without effects",
            );
        }
        if exact.is_empty()
            && (function.effects.contains("atoll.change") || function.effects.contains("atoll.pay"))
        {
            report(
                "effects",
                "Select an exact record before proposing a change or an enrolment payment",
            );
        }
        if function.effects.contains("atoll.transfer") && function.accounts.len() < 2 {
            report("accounts", "Supply both account handles for a transfer");
        }
        for (alias, source) in &function.accounts {
            let player = matches!(source.as_str(), "caller" | "subject")
                || function
                    .inputs
                    .get(source)
                    .is_some_and(|ty| ty == "atoll.player");
            let record = exact.contains(source.as_str());
            if !name(alias) || player == record {
                report(
                    alias,
                    "Bind a named account to one player or one exact record read",
                );
            }
        }
        for (alias, usage) in &function.facts {
            if !name(alias) {
                report("facts", "Give each fact a short name");
            } else if let Err(message) = self.require(usage, &function.inputs, false) {
                report(alias, &format!("{message} ({})", usage.fact));
            }
        }
    }
}

fn players(definition: &Definition) -> bool {
    let mut seen = BTreeSet::new();
    definition.players.iter().all(|path| {
        let path = if definition.field(path).is_some_and(|f| f["type"] == "array") {
            format!("{path}/*")
        } else {
            path.clone()
        };
        definition
            .field(&path)
            .is_some_and(|f| f["type"] == "string")
            && !definition.references.contains_key(&path)
            && seen.insert(path)
    })
}

fn paged(function: &Function) -> bool {
    function.reads.values().any(|r| r.limit.is_some())
}

pub(super) fn check(ctx: &super::Scope<'_>, errors: &mut Problems) {
    let part = ctx.part;
    let local = ctx.local;
    for (line, item) in &part.provide {
        if errors.full() {
            break;
        }
        let id = item.id.as_str();
        let mut report = |message: &str| errors.push(Problem::new(&item.file, 1, message));
        if let Some(definition) = local.definitions.get(id)
            && (!players(definition)
                || matches!(item.kind, Kind::Event { .. }) && !definition.players.is_empty())
        {
            report(
                "Mark distinct private string IDs or lists as players and keep them separate from content references",
            );
        }
        if let Some(fact) = local.facts.get(id) {
            if fact.version == 0 || !part.rights.contains(&fact.right) {
                report("Give the fact a positive version and request its read right");
            }
            if fact_signature(fact, part, local).is_none() {
                report(
                    "Project one scalar field of this part's state and compare it only to a value of its type",
                );
            }
        }
        if let Some(operation) = local.operations.get(id)
            && let Some(function) = ctx.function(&operation.uses)
        {
            if operation.risk != Risk::Read && paged(function) {
                report("Use a bounded page only in a read operation");
            }
            if let Some(required) = &operation.requires
                && let Err(message) = ctx.require(required, &function.inputs, true)
            {
                report(&format!("{message} ({})", required.fact));
            }
        }
        if let Some(recipe) = local.recipes.get(id) {
            for step in &recipe.steps {
                if ctx.function(&step.uses).is_some_and(paged) {
                    report("Use a bounded page only in a read operation, outside recipes");
                }
                if let Some((_, _, fact)) = ctx.fact(&step.uses)
                    && !part.rights.contains(&fact.right)
                {
                    report("Request the fact's read right in this part");
                }
            }
        }
        if let Kind::Service { functions, .. } | Kind::Game { functions, .. } = &item.kind {
            for (method, function) in functions {
                let function_id = format!("{id}.{method}");
                ctx.selections(&function_id, function, |alias, message| {
                    errors.push(Problem::new(
                        "part.toml",
                        *line,
                        format!("{message} ({function_id}, {alias})"),
                    ));
                });
            }
        }
    }
}
