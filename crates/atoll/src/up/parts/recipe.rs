//! Evaluate a checked network recipe against one caller-owned snapshot.
//! Invocations return named values. The caller collects their proposals
//! separately and must discard all of them if any step fails.

use std::collections::{BTreeMap, BTreeSet};

use atoll_control::settlement::DeliveryRequest;
use atoll_part::{
    ActiveSet, Function, Kind,
    recipe::{Execution, Ports, Recipe, Step},
};
use atoll_store::{Error, Result};
use atoll_types::{ApiError, ErrorCode, players::PlayerRef};
use serde_json::{Map, Value};

#[cfg(test)]
mod tests;

// The checker bounds each file. Repeated use of the same inner recipe can
// still expand exponentially. Charge the whole expansion before invoking it.
const MAX_STEPS: usize = 128;
const MAX_DEPTH: usize = 16;
const MAX_WIRED_BYTES: usize = 4 * 1024 * 1024;

fn invalid() -> Error {
    ApiError::new(
        ErrorCode::InvalidInput,
        "Check the recipe's inputs and outputs",
    )
    .into()
}

fn too_large() -> Error {
    ApiError::new(ErrorCode::Unavailable, "The recipe exceeds its work limit").into()
}

/// Only subscriptions start deliveries. Dependency order and then the
/// permanent recipe name give a stable order without opening a component.
/// A click starts only the recipes that wait for its word, and only those of
/// parts that know this word for the type of the clicked entry.
pub(super) fn listeners(
    active: &ActiveSet,
    kind: &str,
    version: u32,
    click: Option<(&str, &str)>,
) -> Vec<String> {
    let word = click.map(|(word, _)| word);
    active
        .parts()
        .filter(|part| click.is_none_or(|(word, entry)| active.hears(part, word, entry)))
        .flat_map(|part| &part.documents.recipes)
        .filter(|(_, recipe)| {
            recipe.scope == Execution::Network
                && recipe.on.as_ref().is_some_and(|on| {
                    on.event == kind && on.version == version && on.word.as_deref() == word
                })
        })
        .map(|(id, _)| id.clone())
        .collect()
}

fn recipe<'a>(active: &'a ActiveSet, id: &str) -> Option<&'a Recipe> {
    let (owner, _) = active.contribution(id)?;
    owner.documents.recipes.get(id)
}

/// A subscription has no client-supplied argument bag. Bind a selected
/// definition and player from host context even if the body contains an
/// identically named field. Scalar inputs can select public event fields.
pub(super) fn arguments(active: &ActiveSet, request: &DeliveryRequest) -> Result<Value> {
    let graph = recipe(active, &request.consumer).ok_or_else(invalid)?;
    if request.arguments != serde_json::json!({}) {
        return Err(invalid());
    }
    event_fields(&graph.inputs, request)
}

fn event_fields(ports: &Ports, request: &DeliveryRequest) -> Result<Value> {
    let mut fields = Map::new();
    for (name, ty) in ports {
        let value = match ty.as_str() {
            "atoll.delivery" => Value::Null,
            "atoll.player" => serde_json::to_value(request.subject.ok_or_else(invalid)?)?,
            "atoll.text" | "atoll.number" | "atoll.boolean" | "atoll.list" | "atoll.time" => {
                request
                    .trigger
                    .body
                    .get(name)
                    .cloned()
                    .ok_or_else(invalid)?
            }
            "atoll.proposal" => return Err(invalid()),
            _ => {
                let pins = request
                    .pins
                    .as_ref()
                    .filter(|p| ty == &p.family || ty == "atoll.entry")
                    .ok_or_else(invalid)?;
                serde_json::to_value(pins.root.id)?
            }
        };
        fields.insert(name.clone(), value);
    }
    Ok(Value::Object(fields))
}

/// One call of the expansion, and the parts that answer for it.
pub(super) struct Use {
    pub name: String,
    pub by: BTreeSet<String>,
}

/// Preflight and execution share the same expansion, including operator
/// choices on nested steps. Count each call even if two use the same name.
pub(super) fn uses(active: &ActiveSet, id: &str) -> Result<Vec<Use>> {
    let mut uses = Vec::new();
    plan(active, id)?.visit(&BTreeSet::new(), &mut uses);
    Ok(uses)
}

pub(super) fn steps(active: &ActiveSet, id: &str) -> Result<Vec<String>> {
    Ok(uses(active, id)?
        .into_iter()
        .map(|step| step.name)
        .collect())
}

/// The authenticated event is passed separately in the guest interface.
/// Its wire carries only a marker, never caller-supplied evidence. Likewise
/// a proposal on a wire is a reference to work held by the host.
pub(super) fn run(
    active: &ActiveSet,
    id: &str,
    mut arguments: Value,
    mut invoke: impl FnMut(&str, Value) -> Result<Value>,
) -> Result<Value> {
    let plan = plan(active, id)?;
    let fields = arguments.as_object_mut().ok_or_else(invalid)?;
    for (name, ty) in &plan.recipe.inputs {
        match ty.as_str() {
            "atoll.delivery" => {
                fields.entry(name.clone()).or_insert(Value::Null);
            }
            "atoll.proposal" => return Err(invalid()),
            _ => {}
        }
    }
    let mut budget = Budget(MAX_WIRED_BYTES);
    budget.charge(&arguments)?;
    plan.evaluate(arguments, &mut budget, &mut invoke)
}

struct Wire<'a> {
    source: &'a str,
    output: &'a str,
    input: &'a str,
}

struct Plan<'a> {
    owner: &'a str,
    recipe: &'a Recipe,
    inputs: BTreeMap<&'a str, Vec<Wire<'a>>>,
    order: Vec<Call<'a>>,
}

struct Call<'a> {
    step: &'a Step,
    uses: &'a str,
    /// Another part than the recipe's owner that puts `uses` here.
    filled: Option<&'a str>,
    nested: Option<Plan<'a>>,
    function: Option<&'a Function>,
}

fn plan<'a>(active: &'a ActiveSet, id: &str) -> Result<Plan<'a>> {
    let root = recipe(active, id).ok_or_else(invalid)?;
    let mut remaining = MAX_STEPS;
    expand(active, id, root, 0, &mut remaining)
}

fn expand<'a>(
    active: &'a ActiveSet,
    id: &str,
    graph: &'a Recipe,
    depth: usize,
    remaining: &mut usize,
) -> Result<Plan<'a>> {
    if depth >= MAX_DEPTH {
        return Err(too_large());
    }
    *remaining = remaining
        .checked_sub(graph.steps.len())
        .ok_or_else(too_large)?;
    if graph.scope != Execution::Network || (depth > 0 && graph.on.is_some()) {
        return Err(invalid());
    }
    let mut inputs = BTreeMap::<_, Vec<Wire<'_>>>::new();
    for edge in &graph.connections {
        let (source, output) = edge.from.split_once('.').ok_or_else(invalid)?;
        let (target, input) = edge.to.split_once('.').ok_or_else(invalid)?;
        inputs.entry(target).or_default().push(Wire {
            source,
            output,
            input,
        });
    }

    // Break ties by the author's declared order. Each pass removes one
    // step. A blocked graph or an incompatible replacement fails closed.
    let (owner, _) = active.contribution(id).ok_or_else(invalid)?;
    let owner = owner.manifest.id.as_str();
    let bindings = active.resolution().bindings.get(id);
    let mut pending: Vec<_> = graph.steps.iter().collect();
    let mut ready = BTreeSet::from(["input"]);
    let mut order = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let index = pending
            .iter()
            .position(|step| {
                inputs
                    .get(step.id.as_str())
                    .is_none_or(|wires| wires.iter().all(|wire| ready.contains(wire.source)))
            })
            .ok_or_else(invalid)?;
        let step = pending.remove(index);
        let choice = bindings.and_then(|choices| choices.get(&step.id));
        let uses = choice.unwrap_or(&step.uses).as_str();
        let filled = choice
            .and_then(|_| filler(active, id, &step.id))
            .filter(|part| *part != owner);
        let nested = recipe(active, uses)
            .map(|child| expand(active, uses, child, depth + 1, remaining))
            .transpose()?;
        let function = uses.rsplit_once('.').and_then(|(component, name)| {
            let (_, item) = active.contribution(component)?;
            match &item.kind {
                Kind::Service { functions, .. } => functions.get(name),
                _ => None,
            }
        });
        order.push(Call {
            step,
            uses,
            filled,
            nested,
            function,
        });
        ready.insert(&step.id);
    }
    Ok(Plan {
        owner,
        recipe: graph,
        inputs,
        order,
    })
}

/// The part whose folder or local choice replaces this step.
fn filler<'a>(active: &'a ActiveSet, recipe: &str, step: &str) -> Option<&'a str> {
    let mut parts = active.parts();
    let part = parts.find(|part| {
        let mut choices = part.manifest.replace.iter();
        choices.any(|(_, choice)| choice.recipe == recipe && choice.step == step)
    })?;
    Some(&part.manifest.id)
}

impl Plan<'_> {
    /// Everyone on the way to a call answers for it. A part that fills a
    /// step of another one does so in place of the author of that step, who
    /// never agreed to it. Whoever uses the recipe still answers.
    fn visit(&self, above: &BTreeSet<String>, uses: &mut Vec<Use>) {
        let mut own = above.clone();
        own.insert(self.owner.to_owned());
        for call in &self.order {
            let mut by = own.clone();
            if let Some(part) = call.filled {
                by.remove(self.owner);
                by.insert(part.to_owned());
            }
            if let Some(inner) = &call.nested {
                inner.visit(&by, uses);
            } else {
                uses.push(Use {
                    name: call.uses.to_owned(),
                    by,
                });
            }
        }
    }

    fn wired(
        &self,
        target: &str,
        values: &BTreeMap<&str, Value>,
        budget: &mut Budget,
    ) -> Result<Map<String, Value>> {
        let mut args = Map::new();
        for wire in self.inputs.get(target).into_iter().flatten() {
            let value = values
                .get(wire.source)
                .and_then(|fields| fields.get(wire.output))
                .ok_or_else(invalid)?;
            budget.charge(value)?;
            args.insert(wire.input.to_owned(), value.clone());
        }
        Ok(args)
    }

    fn evaluate(
        &self,
        arguments: Value,
        budget: &mut Budget,
        invoke: &mut impl FnMut(&str, Value) -> Result<Value>,
    ) -> Result<Value> {
        check_ports(&self.recipe.inputs, &arguments)?;
        let mut values = BTreeMap::from([("input", arguments)]);
        for call in &self.order {
            let mut args = self.wired(&call.step.id, &values, budget)?;
            for (name, value) in &call.step.constants {
                budget.charge(value)?;
                args.insert(name.clone(), value.clone());
            }
            let args = Value::Object(args);
            let result = if let Some(child) = &call.nested {
                child.evaluate(args, budget, invoke)?
            } else if let Some(f) = call.function {
                check_ports(&f.inputs, &args)?;
                let players: BTreeSet<_> = f
                    .inputs
                    .iter()
                    .filter(|(_, ty)| *ty == "atoll.player")
                    .filter_map(|(name, _)| args[name].as_str().map(str::to_owned))
                    .collect();
                let mut output = invoke(call.uses, args)?;
                budget.charge(&output)?;
                if output.is_null() && f.outputs.values().all(|ty| ty == "atoll.proposal") {
                    output = Value::Object(
                        f.outputs
                            .keys()
                            .map(|name| (name.clone(), Value::Null))
                            .collect(),
                    );
                }
                check_ports(&f.outputs, &output)?;
                for (name, ty) in &f.outputs {
                    if ty == "atoll.player"
                        && !players.contains(output[name].as_str().ok_or_else(invalid)?)
                    {
                        return Err(invalid());
                    }
                }
                output
            } else {
                // Facts and catalogue actions are evaluated by the host.
                let output = invoke(call.uses, args)?;
                budget.charge(&output)?;
                output
            };
            values.insert(call.step.id.as_str(), result);
        }
        let output = Value::Object(self.wired("output", &values, budget)?);
        check_ports(&self.recipe.outputs, &output)?;
        Ok(output)
    }
}

pub(super) fn check_ports(ports: &Ports, values: &Value) -> Result<()> {
    let fields = values.as_object().ok_or_else(invalid)?;
    if fields.len() != ports.len() {
        return Err(invalid());
    }
    for (name, ty) in ports {
        let value = fields.get(name).ok_or_else(invalid)?;
        let valid = match ty.as_str() {
            "atoll.boolean" => value.is_boolean(),
            "atoll.number" => value.is_number(),
            "atoll.time" => value.is_u64(),
            "atoll.text" => value.is_string(),
            "atoll.list" => value.is_array(),
            "atoll.delivery" | "atoll.proposal" => value.is_null(),
            "atoll.player" => value
                .as_str()
                .is_some_and(|id| id.parse::<PlayerRef>().is_ok()),
            // Entry ports carry a reference. Only the host resolves its
            // pinned value and verifies its family and release.
            _ => value.as_str().is_some_and(|id| !id.is_empty()),
        };
        if !valid {
            return Err(invalid());
        }
    }
    Ok(())
}

// Charge the nodes as well as text so a short array of nulls cannot
// consume many times its encoded size. Charge each fan-out before cloning.
struct Budget(usize);

impl Budget {
    fn take(&mut self, amount: usize) -> Result<()> {
        self.0 = self.0.checked_sub(amount).ok_or_else(too_large)?;
        Ok(())
    }

    fn charge(&mut self, value: &Value) -> Result<()> {
        self.take(64)?;
        match value {
            Value::String(text) => self.take(text.len())?,
            Value::Array(values) => {
                for value in values {
                    self.charge(value)?;
                }
            }
            Value::Object(fields) => {
                for (name, value) in fields {
                    self.take(name.len())?;
                    self.charge(value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
