//! Saved, editable wiring. A step names an implementation, never a position
//! in a source file. Each connection carries one value between named ports.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{name, qualified};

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

/// A subscription is indexed without starting the guest.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    /// Host or contributed event.
    pub event: String,
    /// Exact event schema.
    pub version: u32,
}

/// A versioned public signature and its replaceable implementation.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// Positive contract revision.
    #[schemars(range(min = 1))]
    pub version: u32,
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

/// A replaceable use of a concept.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Permanent within the recipe.
    pub id: String,
    /// How to present and constrain this step.
    pub concept: Concept,
    /// Named inner recipe, service, game or host primitive.
    pub uses: String,
    /// Named function of a service, when applicable.
    pub function: Option<String>,
    /// Caller-visible inputs.
    pub inputs: Ports,
    /// Caller-visible outputs.
    pub outputs: Ports,
}

/// A single edge in an acyclic graph.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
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

impl Recipe {
    /// Report invalid wires and signatures as (field or ID, explanation).
    pub fn validate(&self, issue: &mut impl FnMut(&str, &str)) {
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
        // Keep planning, diffs and input fan-out bounded even before execution.
        if self.steps.is_empty() || self.steps.len() > 128 || self.connections.len() > 512 {
            issue("steps", "Use 1 to 128 steps and at most 512 connections");
            return;
        }
        let mut sources = BTreeMap::new();
        let mut targets = BTreeMap::new();
        let mut graph = BTreeMap::new();
        ports("input", &self.inputs, &mut sources, issue);
        ports("output", &self.outputs, &mut targets, issue);
        for step in &self.steps {
            let id = step.id.as_str();
            if !name(id)
                || matches!(id, "input" | "output")
                || graph.insert(id, BTreeSet::new()).is_some()
            {
                issue(
                    id,
                    "Give each step a distinct ID other than input or output",
                );
            }
            if !qualified(&step.uses) || step.function.as_ref().is_some_and(|f| !name(f)) {
                issue(id, "Choose a named implementation and a valid function");
            }
            ports(id, &step.inputs, &mut targets, issue);
            ports(id, &step.outputs, &mut sources, issue);
        }
        let mut ids = BTreeSet::new();
        let mut connected = BTreeSet::new();
        for edge in &self.connections {
            if !name(&edge.id) || !ids.insert(&edge.id) {
                issue(&edge.id, "Give each connection a distinct stable ID");
            }
            if !connected.insert(&edge.to) {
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
        for key in targets.keys().filter(|k| !connected.contains(k)) {
            issue("connections", &format!("Connect {key} to a source"));
        }
        if crate::resolve::ordered(graph).is_err() {
            issue("connections", "Remove the cycle between steps");
        }
    }
}

fn ports<'a>(
    owner: &str,
    ports: &'a Ports,
    map: &mut BTreeMap<String, &'a str>,
    issue: &mut impl FnMut(&str, &str),
) {
    for (port, ty) in ports {
        if !name(port) || !qualified(ty) {
            issue(port, "Use a short port name and a dotted type ID");
        }
        map.insert(format!("{owner}.{port}"), ty);
    }
}
