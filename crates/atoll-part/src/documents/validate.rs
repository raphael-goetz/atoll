use std::collections::{BTreeMap, BTreeSet};

use jsonschema::{Retrieve, Uri};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{Definition, Documents, Operation, Risk};
use crate::{
    Contribution, Kind, Manifest, Problem,
    page::{Page, Widget},
    qualified,
    recipe::Recipe,
    resolve::ordered,
};

type Files = BTreeMap<String, Vec<u8>>;
pub(crate) type Lookup<'a> = dyn Fn(&str) -> Option<(Risk, String)> + 'a;

struct Offline;

impl Retrieve for Offline {
    fn retrieve(&self, _: &Uri<String>) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("Only local schema references are available".into())
    }
}

fn schema(value: &Value) -> bool {
    value.is_object()
        && jsonschema::options()
            .with_retriever(Offline)
            .build(value)
            .is_ok()
}

pub(crate) fn json<T: DeserializeOwned>(
    file: &str,
    data: &[u8],
    errors: &mut Vec<Problem>,
) -> Option<T> {
    match super::strict::from_slice(data) {
        Ok(value) => Some(value),
        Err(e) => {
            errors.push(Problem::new(file, e.line(), format!("Check the JSON. {e}")));
            None
        }
    }
}

fn issue<'a>(
    item: &'a Contribution,
    data: &'a [u8],
    errors: &'a mut Vec<Problem>,
) -> impl FnMut(&str, &str) + 'a {
    move |key, message| {
        let quoted = format!("\"{key}\"");
        let line = data
            .split(|&b| b == b'\n')
            .position(|s| s.windows(quoted.len()).any(|w| w == quoted.as_bytes()))
            .unwrap_or(0)
            + 1;
        errors.push(Problem::new(&item.file, line, message));
    }
}

pub(crate) fn documents(
    part: &Manifest,
    files: &Files,
    dependencies: &[crate::Checked],
    lookup: Option<&Lookup<'_>>,
    errors: &mut Vec<Problem>,
) -> Documents {
    let direct = || {
        dependencies
            .iter()
            .filter(|d| part.require.iter().any(|(_, dep)| dep.id == d.manifest.id))
    };
    let mut types = BTreeMap::new();
    let mut recipes = BTreeMap::new();
    let mut pages = vec![];
    let mut operations = BTreeMap::new();
    let mut addresses: BTreeSet<_> = dependencies
        .iter()
        .flat_map(|d| d.documents.pages.values().map(|p| p.address.clone()))
        .collect();
    let exports: BTreeMap<_, _> = direct()
        .flat_map(|d| &d.manifest.provide)
        .chain(&part.provide)
        .map(|(_, i)| (i.id.as_str(), &i.kind))
        .collect();
    for (line, item) in &part.provide {
        let Some(data) = files.get(&item.file) else {
            errors.push(Problem::manifest(
                *line,
                format!("File not found. Add {}", item.file),
            ));
            continue;
        };
        // One Studio page is fetched on demand. Other JSON must fit a
        // standard management request. Components share the game host guard.
        let limit = match item.kind {
            Kind::Pack { .. } => continue,
            Kind::Game { .. } | Kind::Service { .. } => 8 * 1024 * 1024,
            Kind::Page {} => 32 * 1024,
            _ => 256 * 1024,
        };
        if data.is_empty() || data.len() > limit {
            errors.push(Problem::new(
                &item.file,
                1,
                format!("Provide a non-empty file of at most {} KiB", limit / 1024),
            ));
            continue;
        }
        let id = item.id.as_str();
        match &item.kind {
            Kind::Type {} | Kind::State { .. } | Kind::Event { .. } => {
                let Some(t) = json::<Definition>(&item.file, data, errors) else {
                    continue;
                };
                let mut report = issue(item, data, errors);
                if t.version == 0 {
                    report("version", "Give the schema a positive version");
                }
                if !schema(&t.json_schema) {
                    report("json_schema", "Provide a valid, self-contained JSON Schema");
                }
                if matches!(item.kind, Kind::Event { .. })
                    && (t.json_schema["type"] != "object"
                        || t.json_schema["additionalProperties"] != false
                        || !t.references.is_empty())
                {
                    report(
                        "json_schema",
                        "List public event fields explicitly, close the object and omit private references",
                    );
                }
                for (from, converter) in &t.migrations {
                    if *from == 0 || *from >= t.version || !qualified(converter) {
                        report(
                            converter,
                            "Name a converter from an earlier positive version",
                        );
                    }
                }
                for (path, target) in &t.references {
                    if !qualified(target)
                        || (!target.starts_with("atoll.")
                            && !matches!(exports.get(target.as_str()), Some(Kind::Type {})))
                        || !t.field(path).is_some_and(|field| {
                            field["type"] == "string"
                                || (field["type"] == "array" && field["items"]["type"] == "string")
                        })
                    {
                        report(
                            path,
                            "Point to a string ID or list of IDs. Use * for each array member and name the target type",
                        );
                    }
                }
                types.insert(id, t);
            }
            Kind::Operation {} => {
                if lookup.is_some_and(|get| get(id).is_some()) {
                    errors.push(Problem::manifest(
                        *line,
                        format!("The host already owns operation {id}"),
                    ));
                }
                let Some(op) = json::<Operation>(&item.file, data, errors) else {
                    continue;
                };
                let mut report = issue(item, data, errors);
                if op.version == 0 || op.summary.trim().is_empty() {
                    report("version", "Give the operation a version and summary");
                }
                if !part.rights.contains(&op.right) {
                    report("right", "Request this right in part.toml");
                }
                if !matches!(exports.get(op.service.as_str()), Some(Kind::Service { .. })) {
                    report(
                        "service",
                        "Name a service from this part or a direct dependency",
                    );
                }
                if !schema(&op.input) {
                    report("input", "Supply a self-contained request schema");
                }
                if !schema(&op.output) {
                    report("output", "Supply a self-contained response schema");
                }
                operations.insert(id, op);
            }
            Kind::Page {} => {
                let Some(page) = json::<Page>(&item.file, data, errors) else {
                    continue;
                };
                let mut report = issue(item, data, errors);
                page.validate(&mut report);
                if !addresses.insert(page.address.clone()) {
                    report("address", "Give this page its own address");
                }
                pages.push((item, page));
            }
            Kind::Recipe {} => {
                let Some(recipe) = json::<Recipe>(&item.file, data, errors) else {
                    continue;
                };
                recipe.validate(&mut issue(item, data, errors));
                recipes.insert(id, (item, recipe));
            }
            Kind::Service { .. } | Kind::Game { .. } => {
                let (interface, callback) = if matches!(item.kind, Kind::Service { .. }) {
                    ("atoll:service/handler@0.1.0", "handle")
                } else {
                    ("atoll:game/callbacks@0.1.0", "match-created")
                };
                if !component(data, interface, callback) {
                    errors.push(Problem::new(
                        &item.file,
                        1,
                        format!("Build a WebAssembly component exporting {interface}"),
                    ));
                }
            }
            Kind::Texts {} => {
                json::<BTreeMap<String, String>>(&item.file, data, errors);
            }
            Kind::Test {} => {
                json::<Value>(&item.file, data, errors);
            }
            Kind::Pack { .. } => {}
        }
    }

    for (item, page) in &pages {
        let mut report = issue(item, &files[&item.file], errors);
        let mut calls: Vec<_> = page.reads.values().map(|call| (call, true)).collect();
        let mut todo: Vec<_> = page.blocks.iter().collect();
        while let Some(block) = todo.pop() {
            match &block.widget {
                Widget::Form {
                    definition, fields, ..
                } => {
                    let Some(t) = types
                        .get(definition.as_str())
                        .or_else(|| direct().find_map(|d| d.documents.definitions.get(definition)))
                    else {
                        report(definition, "Choose a declared content type");
                        continue;
                    };
                    if !matches!(exports.get(definition.as_str()), Some(Kind::Type {})) {
                        report(definition, "Choose an editable content type");
                    }
                    for field in fields {
                        let Some(value) = t.field(&field.path) else {
                            report(&field.path, "Choose a field of the form's type");
                            continue;
                        };
                        if field.picker.is_some()
                            && field.picker.as_ref() != t.references.get(&field.path)
                        {
                            report(
                                &field.path,
                                "Match the picker to the field's reference type",
                            );
                        }
                        if let Some(key) = &field.reorder_by
                            && (value["type"] != "array"
                                || value["items"]["properties"][key]["type"] != "string"
                                || !value["items"]["required"]
                                    .as_array()
                                    .is_some_and(|a| a.iter().any(|k| k == key)))
                        {
                            report(
                                &field.path,
                                "Reorder a list by a required permanent string ID",
                            );
                        }
                    }
                }
                Widget::Section { children } | Widget::Details { children } => {
                    todo.extend(children)
                }
                Widget::Action { call, .. } => calls.push((call, false)),
                _ => {}
            }
        }
        for (call, read) in calls {
            let id = call.operation.as_str();
            let (risk, right) = if let Some(op) = operations
                .get(id)
                .or_else(|| direct().find_map(|d| d.documents.operations.get(id)))
            {
                (op.risk, op.right.clone())
            } else if let Some(lookup) = lookup {
                let Some(description) = lookup(id) else {
                    report(id, "Choose a registered operation");
                    continue;
                };
                description
            } else {
                continue;
            };
            if read && risk != Risk::Read {
                report(id, "Bind this read to a read operation");
            }
            if !part.rights.contains(&right) {
                report(id, &format!("Request {right} in part.toml"));
            }
        }
    }
    for (&id, (item, recipe)) in &recipes {
        let mut report = issue(item, &files[&item.file], errors);
        if let Some(on) = &recipe.on
            && (!on.event.starts_with("atoll.") || exports.contains_key(on.event.as_str()))
        {
            let declared = types
                .get(on.event.as_str())
                .or_else(|| direct().find_map(|d| d.documents.definitions.get(&on.event)));
            if !matches!(exports.get(on.event.as_str()),Some(Kind::Event{right}) if part.rights.contains(right))
                || declared.is_none_or(|schema| schema.version != on.version)
            {
                report(
                    &on.event,
                    "Choose a declared event version and request its read right",
                );
            }
        }
        for step in &recipe.steps {
            let replacement = part
                .replace
                .iter()
                .find(|(_, r)| r.recipe == id && r.step == step.id);
            let target = replacement.map_or(step.uses.as_str(), |(_, r)| r.with.as_str());
            if let Some(inner) = recipes
                .get(target)
                .map(|(_, r)| r)
                .or_else(|| direct().find_map(|d| d.documents.recipes.get(target)))
            {
                if inner.inputs != step.inputs
                    || inner.outputs != step.outputs
                    || inner.on.is_some()
                {
                    report(
                        &step.id,
                        "Match the child recipe's named inputs and outputs and omit its subscription",
                    );
                }
            } else if !target.starts_with("atoll.")
                && !matches!(
                    exports.get(target),
                    Some(Kind::Service { .. } | Kind::Game { .. })
                )
            {
                report(
                    &step.id,
                    "Choose a declared recipe, service, game or host concept",
                );
            }
        }
    }
    for (n, r) in &part.replace {
        let find = |name: &str| {
            recipes
                .get(name)
                .map(|(_, r)| r)
                .or_else(|| direct().find_map(|d| d.documents.recipes.get(name)))
        };
        let step =
            find(&r.recipe).and_then(|recipe| recipe.steps.iter().find(|step| step.id == r.step));
        if let (Some(step), Some(inner)) = (step, find(&r.with)) {
            if step.inputs != inner.inputs || step.outputs != inner.outputs || inner.on.is_some() {
                errors.push(Problem::manifest(
                    *n,
                    "Match the replaced step's inputs and outputs",
                ));
            }
        } else {
            errors.push(Problem::manifest(
                *n,
                "Choose an existing step and a replacement recipe",
            ));
        }
    }
    // A replacement in a consumer may make a dependency call back into it.
    // Check the effective graph across the entire proposed set.
    let all: BTreeMap<_, _> = dependencies
        .iter()
        .flat_map(|d| d.documents.recipes.iter().map(|(id, r)| (id.as_str(), r)))
        .chain(recipes.iter().map(|(&id, (_, r))| (id, r)))
        .collect();
    let overrides: BTreeMap<_, _> = dependencies
        .iter()
        .flat_map(|d| &d.manifest.replace)
        .chain(&part.replace)
        .map(|(_, r)| ((r.recipe.as_str(), r.step.as_str()), r.with.as_str()))
        .collect();
    let graph = all
        .iter()
        .map(|(&id, recipe)| {
            let deps = recipe
                .steps
                .iter()
                .map(|step| {
                    overrides
                        .get(&(id, step.id.as_str()))
                        .copied()
                        .unwrap_or(&step.uses)
                })
                .filter(|target| all.contains_key(target))
                .collect();
            (id, deps)
        })
        .collect();
    if let Err(blocked) = ordered(graph) {
        for id in blocked {
            if let Some((item, _)) = recipes.get(id) {
                errors.push(Problem::new(
                    &item.file,
                    1,
                    "Remove the cycle between recipes",
                ));
            } else if let Some((line, _)) = part.replace.iter().find(|(_, r)| r.recipe == id) {
                errors.push(Problem::manifest(
                    *line,
                    "This replacement creates a cycle between recipes",
                ));
            }
        }
    }
    Documents {
        definitions: types
            .into_iter()
            .map(|(id, t)| (id.to_owned(), t))
            .collect(),
        operations: operations
            .into_iter()
            .map(|(id, o)| (id.to_owned(), o))
            .collect(),
        recipes: recipes
            .into_iter()
            .map(|(id, (_, r))| (id.to_owned(), r))
            .collect(),
        pages: pages
            .into_iter()
            .map(|(item, p)| (item.id.clone(), p))
            .collect(),
    }
}

// Validate component bytes and the named export without compiling or
// instantiating code. The sandbox still checks the full ABI and imports.
fn component(bytes: &[u8], interface: &str, callback: &str) -> bool {
    use wasmparser::component_types::ComponentEntityType;
    if !wasmparser::Parser::is_component(bytes) {
        return false;
    }
    let Ok(types) = wasmparser::Validator::new().validate_all(bytes) else {
        return false;
    };
    let Some(export) = types.component_item_for_export(interface) else {
        return false;
    };
    let ComponentEntityType::Instance(instance) = export.ty else {
        return false;
    };
    types[instance]
        .exports
        .get(callback)
        .is_some_and(|item| matches!(item.ty, ComponentEntityType::Func(_)))
}
