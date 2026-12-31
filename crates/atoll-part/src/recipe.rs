//! Saved, editable wiring. A step names an implementation, never a position
//! in a source file. Each connection carries one value between named ports.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{name, qualified};

// A wire has two endpoints. Bound the total declarations too, including
// unused ports, before allocating keys for the connection graph.
const MAX_CONNECTIONS: usize = 512;
const MAX_PORTS: usize = 2 * MAX_CONNECTIONS;

/// The public vocabulary shared by games, services and views.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Concept {
    /// An immutable typed value or reference.
    Definition,
    /// Who is involved.
    Subject,
    /// A named point, region or destination.
    Place,
    /// A scoped, conditional value.
    State,
    /// An authenticated fact.
    Event,
    /// A read-only decision.
    Condition,
    /// A proposed change with an outcome.
    Action,
    /// Authority checked at execution.
    Right,
    /// An authorized presentation.
    View,
}

/// A named port maps to a qualified type ID.
pub type Ports = BTreeMap<String, String>;

/// Where a recipe and all of its steps run.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Execution {
    /// One delivery in the network, with host-managed state.
    #[default]
    Network,
    /// The lifetime of one match.
    Match,
}

/// Caller-visible contract of a declared function, fact or inner recipe.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    /// Execution context required by the implementation.
    #[serde(default)]
    pub scope: Execution,
    /// Values the caller must supply.
    pub inputs: Ports,
    /// Values the implementation produces.
    pub outputs: Ports,
}

/// A subscription is indexed without starting the guest.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    /// Host or contributed event.
    pub event: String,
    /// Exact event schema.
    pub version: u32,
    /// Declared word that a click has to carry. Clicks need one, and no
    /// other event has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word: Option<String>,
}

/// A versioned public signature and its replaceable implementation.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// Positive contract revision.
    #[schemars(range(min = 1))]
    pub version: u32,
    /// Network by default. A game is a recipe scoped to a match.
    #[serde(default)]
    pub scope: Execution,
    /// Type of the game's settings, when this recipe starts a game.
    pub settings: Option<String>,
    /// Absent for an inner recipe called by a parent.
    pub on: Option<Subscription>,
    /// Values available as input.name.
    pub inputs: Ports,
    /// Values required at output.name.
    pub outputs: Ports,
    /// Stable presentation order. Connections determine data dependencies.
    pub steps: Vec<Step>,
    /// Typed edges, each with a stable ID.
    pub connections: Vec<Connection>,
}

/// A replaceable use of a declared signature.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Permanent within the recipe.
    pub id: String,
    /// Dotted name of a function, fact, inner recipe or host primitive.
    pub uses: String,
    /// Fixed values for named inputs that do not receive a connection.
    #[serde(default)]
    pub constants: BTreeMap<String, Value>,
}

/// A single edge in an acyclic graph.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    /// Permanent within the recipe.
    pub id: String,
    /// input.name or step.name.
    pub from: String,
    /// step.name or output.name.
    pub to: String,
}

/// Structural JSON Schema. Wiring and child signatures need a second check.
pub fn schema() -> schemars::Schema {
    schemars::schema_for!(Recipe)
}

fn rows<'a>(document: &'a Value, list: &str) -> BTreeMap<&'a str, &'a Value> {
    document[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row["id"].as_str()?, row)))
        .collect()
}

/// Replay local changes on a newer document, by step and connection ID.
/// `base` is what the local document started from. Everything outside these
/// lists comes from the newer document. Where both sides changed the same
/// ID, nothing is merged and the error names it. Check the result like any
/// other recipe, as the steps behind unchanged names may be new.
pub fn rebase(base: &Value, local: &Value, incoming: &Value) -> Result<Value, String> {
    let mut next = incoming.clone();
    for list in ["steps", "connections"] {
        let before = rows(base, list);
        let edited = rows(local, list);
        let current = rows(incoming, list);
        for (id, old) in &before {
            let edit = edited.get(id);
            if edit == Some(old) || edit == current.get(id) {
                continue;
            }
            if current.get(id) != Some(old) {
                return Err(format!("The part also changed {id}."));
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
    Ok(next)
}

impl Recipe {
    /// Whether callers and events see no difference. An operator can change
    /// how a recipe works, but not what starts it, takes it as a step or
    /// supplies its inputs.
    pub fn same_contract(&self, other: &Self) -> bool {
        self.version == other.version
            && self.scope == other.scope
            && self.settings == other.settings
            && self.on == other.on
            && self.inputs == other.inputs
            && self.outputs == other.outputs
    }

    /// Look up each step's `uses` name and report invalid wiring or signatures
    /// as (field or ID, explanation).
    pub fn validate(
        &self,
        lookup: impl Fn(&str) -> Option<Signature>,
        issue: &mut impl FnMut(&str, &str),
    ) {
        if self.version == 0
            || self
                .on
                .as_ref()
                .is_some_and(|s| !qualified(&s.event) || s.version == 0)
        {
            issue(
                "version",
                "Give the recipe and any event a positive version and name the event",
            );
        }
        if self
            .settings
            .as_ref()
            .is_some_and(|ty| self.scope != Execution::Match || !qualified(ty))
        {
            issue("settings", "Name a settings type on a match recipe");
        }
        // Keep planning, diffs and input fan-out bounded even before execution.
        if self.steps.is_empty()
            || self.steps.len() > 128
            || self.connections.len() > MAX_CONNECTIONS
        {
            issue("steps", "Use 1 to 128 steps and at most 512 connections");
            return;
        }
        let mut total = self.inputs.len() + self.outputs.len();
        if total > MAX_PORTS
            || self
                .steps
                .iter()
                .map(|step| step.constants.len())
                .sum::<usize>()
                > MAX_PORTS
        {
            issue(
                "steps",
                "Use at most 1024 ports across the recipe and all steps",
            );
            return;
        }
        let mut sources = BTreeMap::new();
        let mut targets = BTreeMap::new();
        let mut connected = BTreeSet::new();
        let mut graph = BTreeMap::new();
        ports("input", &self.inputs, &mut sources, issue);
        ports("output", &self.outputs, &mut targets, issue);
        for step in &self.steps {
            let id = step.id.as_str();
            if !name(id) || matches!(id, "input" | "output") || graph.contains_key(id) {
                issue(
                    location(id, "id"),
                    "Give each step a distinct ID other than input or output",
                );
                continue;
            }
            graph.insert(id, BTreeSet::new());
            if !qualified(&step.uses) {
                issue(id, "Choose a dotted name for this step's implementation");
                continue;
            }
            let Some(signature) = lookup(&step.uses) else {
                issue(
                    &step.uses,
                    &format!(
                        "Choose a declared function, fact, recipe or host step for {}",
                        step.uses
                    ),
                );
                continue;
            };
            if signature.scope != self.scope {
                issue(id, "Use a step that runs in the recipe's scope");
                continue;
            }
            total += signature.inputs.len() + signature.outputs.len();
            if total > MAX_PORTS {
                issue(id, "Use at most 1024 ports across the recipe and all steps");
                return;
            }
            ports(id, &signature.inputs, &mut targets, issue);
            ports(id, &signature.outputs, &mut sources, issue);
            for (key, value) in &step.constants {
                if !name(key) || !signature.inputs.contains_key(key) {
                    issue(
                        location(key, id),
                        "Give a constant only to a declared input",
                    );
                    continue;
                }
                let target = format!("{id}.{key}");
                if let Some(ty) = targets.get(&target) {
                    if !constant(ty, value) {
                        issue(
                            key,
                            "Use a constant of the declared type and wire host handles from a trusted source",
                        );
                    }
                    connected.insert(target);
                }
            }
        }
        let mut ids = BTreeSet::new();
        for edge in &self.connections {
            if !name(&edge.id) || !ids.insert(&edge.id) {
                issue(
                    location(&edge.id, "id"),
                    "Give each connection a distinct stable ID",
                );
                continue;
            }
            if targets.contains_key(&edge.to) && !connected.insert(edge.to.clone()) {
                issue(&edge.id, "Connect each input to one source");
            }
            match (sources.get(&edge.from), targets.get(&edge.to)) {
                (Some(a), Some(b)) if a == b => {
                    if let (Some((from, _)), Some((to, _))) =
                        (edge.from.split_once('.'), edge.to.split_once('.'))
                        && from != "input"
                        && let Some(deps) = graph.get_mut(to)
                    {
                        deps.insert(from);
                    }
                }
                (Some(_), Some(_)) => issue(&edge.id, "Connect ports of the same type"),
                _ => issue(&edge.id, "Connect an existing output to an existing input"),
            }
        }
        for key in targets.keys().filter(|k| !connected.contains(*k)) {
            issue("connections", &format!("Connect {key} to a source"));
        }
        if crate::resolve::ordered(graph).is_err() {
            issue("connections", "Remove the cycle between steps");
        }
    }
}

// Opaque delivery and proposal values can only arrive over wires. Other
// declared types may have a schema that the caller validates separately.
fn constant(ty: &str, value: &Value) -> bool {
    match ty {
        "atoll.boolean" => value.is_boolean(),
        "atoll.number" => value.is_number(),
        "atoll.text" => value.is_string(),
        "atoll.time" => value.is_u64(),
        "atoll.list" => value.is_array(),
        "atoll.entry" => value.as_str().is_some_and(|id| !id.is_empty()),
        "atoll.delivery" | "atoll.proposal" | "atoll.player" => false,
        _ => true,
    }
}

// Keep the location hint small even when an invalid ID spans most of a file.
fn location<'a>(key: &'a str, fallback: &'a str) -> &'a str {
    if key.len() <= 96 { key } else { fallback }
}

fn ports(owner: &str, ports: &Ports, map: &mut Ports, issue: &mut impl FnMut(&str, &str)) {
    for (port, ty) in ports {
        if !name(port) || !qualified(ty) {
            issue(
                location(port, owner),
                "Use a short port name and a dotted type ID",
            );
            continue;
        }
        map.insert(format!("{owner}.{port}"), ty.clone());
    }
}
