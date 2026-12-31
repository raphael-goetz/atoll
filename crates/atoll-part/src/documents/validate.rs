mod about;
mod bindings;
mod events;
mod lists;
mod pages;
mod records;
mod references;
mod rhythm;
mod rights;

pub(crate) use bindings::{step, steps};

use std::collections::BTreeMap;

use jsonschema::{Retrieve, Uri};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{Definition, Documents, Operation};
use crate::{
    Contribution, Kind, Manifest, Problem,
    authority::Names,
    list::List,
    page::{self, Page},
    qualified,
    recipe::Recipe,
    resolve::ordered,
};

type Files = BTreeMap<String, Vec<u8>>;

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
    errors: &mut crate::Problems,
) -> Option<T> {
    match super::strict::from_slice(data) {
        Ok(value) => Some(value),
        Err(e) => {
            errors.push(Problem::new(file, e.line(), format!("Check the JSON. {e}")));
            None
        }
    }
}

/// Forms show these texts below a field. Look everywhere, because a reference
/// can point to any place. The names of fields and their possible values stay
/// free.
fn descriptions(schema: &Value, report: &mut dyn FnMut(&str, &str)) {
    let mut open = vec![schema];
    while let Some(value) = open.pop() {
        match value {
            Value::Array(items) => open.extend(items),
            Value::Object(fields) => {
                for (key, value) in fields {
                    match (key.as_str(), value) {
                        ("title" | "description", Value::String(text))
                            if page::credentials(text) =>
                        {
                            report(text, page::CREDENTIALS);
                        }
                        _ => open.push(value),
                    }
                }
            }
            _ => {}
        }
    }
}

fn issue<'a>(
    item: &'a Contribution,
    data: &'a [u8],
    errors: &'a mut crate::Problems,
) -> impl FnMut(&str, &str) + 'a {
    move |key, message| {
        if errors.full() {
            return;
        }
        let key = if key.len() <= 240 { key } else { "" };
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
    rejected: &std::collections::BTreeSet<String>,
    dependencies: &[&crate::Draft],
    draft: bool,
    errors: &mut crate::Problems,
) -> Documents {
    let Ok(host) = crate::catalogue() else {
        errors.push(Problem::manifest(
            1,
            "The installed parts catalogue is unreadable",
        ));
        return Documents::default();
    };
    let direct: Vec<_> = dependencies
        .iter()
        .copied()
        .filter(|d| {
            part.require.iter().any(|(_, dep)| {
                d.manifest.id == dep.id
                    || d.manifest
                        .stands_in
                        .as_ref()
                        .is_some_and(|alias| alias.id == dep.id)
            })
        })
        .collect();
    let mut local = Documents::default();
    let mut addresses = BTreeMap::new();
    for dep in dependencies {
        for (line, item) in &dep.manifest.provide {
            if let Some(page) = dep.documents.pages.get(&item.id)
                && let Some(previous) = addresses.insert(page.address.clone(), item.id.as_str())
            {
                errors.push(Problem::new(
                    &format!("{}/part.toml", dep.manifest.id),
                    *line,
                    format!(
                        "The address {} already belongs to {previous}. Give {} its own address",
                        page.address, item.id
                    ),
                ));
            }
        }
    }
    let exports: BTreeMap<_, _> = direct
        .iter()
        .flat_map(|d| &d.manifest.provide)
        .chain(&part.provide)
        .map(|(_, i)| (i.id.as_str(), &i.kind))
        .collect();
    for (line, item) in &part.provide {
        let Some(data) = files.get(&item.file) else {
            if rejected.contains(&item.file)
                || (draft && matches!(item.kind, Kind::Service { .. } | Kind::Game { .. }))
            {
                continue;
            }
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
            Kind::Page {} | Kind::List { .. } => 32 * 1024,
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
                let Some(mut t) = json::<Definition>(&item.file, data, errors) else {
                    continue;
                };
                let mut report = issue(item, data, errors);
                if t.version == 0 {
                    report("version", "Give the schema a positive version");
                }
                if !schema(&t.json_schema) {
                    report("json_schema", "Provide a valid, self-contained JSON Schema");
                }
                descriptions(&t.json_schema, &mut report);
                if matches!(item.kind, Kind::Event { .. }) && !t.closed_event() {
                    report(
                        "json_schema",
                        "List public event fields explicitly, close the object and omit private references",
                    );
                }
                if !matches!(item.kind, Kind::Type {}) && !t.migrations.is_empty() {
                    report(
                        "migrations",
                        "Remove migrations here. Converting saved records and events is not available yet",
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
                t.normalize_references(
                    |target| {
                        matches!(exports.get(target), Some(Kind::Type {}))
                            || crate::catalogue().is_ok_and(|names| {
                                names.get(target).is_some_and(|h| {
                                    h.kind == crate::HostKind::Type
                                        && h.right.as_ref().is_none_or(|r| part.rights.contains(r))
                                })
                            })
                    },
                    &mut report,
                );
                local.definitions.insert(id.to_owned(), t);
            }
            Kind::Operation {} => {
                let Some(op) = json::<Operation>(&item.file, data, errors) else {
                    continue;
                };
                let mut report = issue(item, data, errors);
                if op.version == 0 || op.summary.trim().is_empty() {
                    report("version", "Give the operation a version and summary");
                }
                if page::credentials(&op.summary) {
                    report("summary", page::CREDENTIALS);
                }
                if let Some(message) = page::too_long(&op.summary, page::SENTENCE) {
                    report("summary", &message);
                }
                if !part.rights.contains(&op.right) {
                    report("right", "Request this right in part.toml");
                }
                if !schema(&op.input) {
                    report("input", "Supply a self-contained request schema");
                }
                descriptions(&op.input, &mut report);
                if !schema(&op.output) {
                    report("output", "Supply a self-contained response schema");
                }
                local.operations.insert(id.to_owned(), op);
            }
            Kind::Page {} => {
                let Some(page) = json::<Page>(&item.file, data, errors) else {
                    continue;
                };
                let mut report = issue(item, data, errors);
                page.validate(&mut report);
                if let Some(previous) = addresses.insert(page.address.clone(), id) {
                    report(
                        "address",
                        &format!(
                            "The address {} already belongs to {previous}. Give this page its own address",
                            page.address
                        ),
                    );
                }
                local.pages.insert(id.to_owned(), page);
            }
            Kind::List { .. } => {
                let Some(list) = json::<List>(&item.file, data, errors) else {
                    continue;
                };
                list.validate(&mut issue(item, data, errors));
                local.lists.insert(id.to_owned(), list);
            }
            Kind::Recipe {} => {
                let Some(recipe) = json::<Recipe>(&item.file, data, errors) else {
                    continue;
                };
                local.recipes.insert(id.to_owned(), recipe);
            }
            Kind::Service { .. } | Kind::Game { .. } => {
                let (interface, callback) = if matches!(item.kind, Kind::Service { .. }) {
                    ("atoll:service/handler@0.1.0", &["handle"][..])
                } else {
                    ("atoll:game/steps@0.1.0", &["start", "invoke", "finish"][..])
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
            Kind::Fact {} => {
                if let Some(fact) = json::<crate::Fact>(&item.file, data, errors) {
                    local.facts.insert(id.to_owned(), fact);
                }
            }
            Kind::Pack { .. } => {}
        }
    }

    let set = dependencies.iter().map(|d| (&d.manifest, &d.documents));
    let scope = Scope {
        part,
        local: &local,
        direct: &direct,
        host,
        names: Names::new(std::iter::once((part, &local)).chain(set)),
    };
    records::check(&scope, errors);
    rhythm::check(&scope, files, errors);
    bindings::check(&scope, dependencies, files, errors);
    pages::check(&scope, files, errors);
    let titles = lists::check(&scope, files, errors);
    let rights = rights::check(&scope, dependencies, errors);
    cycles(part, &local, dependencies, errors);
    local.rights = rights;
    local.titles = titles;
    local
}

struct Scope<'a> {
    part: &'a Manifest,
    local: &'a Documents,
    direct: &'a [&'a crate::Draft],
    host: &'a crate::Catalogue,
    /// The parts of the whole set, including indirect dependencies.
    names: Names<'a>,
}

impl Scope<'_> {
    fn owners(&self) -> impl Iterator<Item = (&Manifest, &Documents)> {
        std::iter::once((self.part, self.local))
            .chain(self.direct.iter().map(|d| (&d.manifest, &d.documents)))
    }

    fn host_item(&self, id: &str) -> Option<&crate::HostItem> {
        self.host.get(id).filter(|h| {
            h.right
                .as_ref()
                .is_none_or(|right| self.part.rights.contains(right))
        })
    }

    /// Whether this part or a direct dependency declares the word, for this
    /// type of entry if one is given.
    fn word(&self, name: &str, entry: Option<&str>) -> bool {
        self.owners().any(|(part, _)| {
            part.words
                .iter()
                .any(|(_, w)| w.name == name && entry.is_none_or(|entry| w.entry == entry))
        })
    }

    fn content(&self, id: &str) -> bool {
        self.host_item(id)
            .is_some_and(|h| h.kind == crate::HostKind::Type)
            || self.owners().any(|(m, _)| {
                m.provide
                    .iter()
                    .any(|(_, i)| i.id == id && matches!(i.kind, Kind::Type {}))
            })
    }
}

fn cycles(
    part: &Manifest,
    local: &Documents,
    dependencies: &[&crate::Draft],
    errors: &mut crate::Problems,
) {
    // A replacement in a consumer may make a dependency call back into it.
    // Check the effective graph across the entire proposed set.
    let all: BTreeMap<_, _> = dependencies
        .iter()
        .flat_map(|d| d.documents.recipes.iter().map(|(id, r)| (id.as_str(), r)))
        .chain(local.recipes.iter().map(|(id, r)| (id.as_str(), r)))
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
            if let Some((_, item)) = part.provide.iter().find(|(_, i)| i.id == id) {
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
            } else if let Some((owner, line)) = dependencies.iter().find_map(|dep| {
                dep.manifest
                    .replace
                    .iter()
                    .find(|(_, r)| r.recipe == id)
                    .map(|(line, _)| (&dep.manifest.id, *line))
            }) {
                errors.push(Problem::new(
                    &format!("{owner}/part.toml"),
                    line,
                    format!("This replacement creates a cycle between recipes through {id}"),
                ));
            } else {
                errors.push(Problem::manifest(
                    1,
                    format!("Remove the cycle between recipes through {id}"),
                ));
            }
        }
    }
}

// Validate component bytes and the named export without compiling or
// instantiating code. The sandbox still checks the full ABI and imports.
fn component(bytes: &[u8], interface: &str, callbacks: &[&str]) -> bool {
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
    callbacks.iter().all(|callback| {
        types[instance]
            .exports
            .get(*callback)
            .is_some_and(|item| matches!(item.ty, ComponentEntityType::Func(_)))
    })
}
