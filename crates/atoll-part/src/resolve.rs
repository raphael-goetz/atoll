//! Resolve one exact set of identities, declared contracts and versions.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Git, Kind, Manifest, Problem};

/// A deterministic plan for a compatible set of exact versions.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Resolution {
    /// Dependencies precede their consumers. Ties use the permanent ID.
    pub order: Vec<String>,
    /// One exact release per identity.
    pub versions: BTreeMap<String, semver::Version>,
    /// Replaced contract identity to the part providing it.
    pub providers: BTreeMap<String, String>,
    /// Chosen Git origins where dependencies prescribe a source.
    pub sources: BTreeMap<String, Git>,
    /// One replacement per recipe and step.
    pub bindings: BTreeMap<String, BTreeMap<String, String>>,
}

/// Check a candidate installation as a whole. Supply one exact version per
/// ID, in any order. The installer retains the old set on failure.
pub fn resolve(parts: &[Manifest]) -> Result<Resolution, Vec<Problem>> {
    for_parts(&parts.iter().collect::<Vec<_>>())
}

pub(crate) fn for_parts(parts: &[&Manifest]) -> Result<Resolution, Vec<Problem>> {
    // Limit the resident index and total graph work for one installation.
    if parts.len() > 256 {
        return Err(vec![Problem::manifest(
            1,
            "Use at most 256 parts in one installation",
        )]);
    }
    let mut errors = crate::Problems::default();
    let mut available = BTreeMap::new();
    let mut owners = BTreeMap::new();
    let mut assets = BTreeSet::new();
    let host = crate::catalogue().map_err(|why| vec![Problem::manifest(1, why)])?;
    let mut tools: BTreeSet<_> = host
        .iter()
        .filter(|(_, h)| h.kind == crate::HostKind::Operation)
        .map(|(id, _)| id.replace('.', "_"))
        .collect();
    let mut public_names: BTreeSet<_> = host.keys().cloned().collect();
    let mut words = BTreeMap::new();
    let mut commands = BTreeMap::new();
    for part in parts {
        if available.insert(&part.id, &part.version).is_some() {
            errors.push(problem(part, 1, "Choose one version of this part"));
        }
        for (line, word) in &part.words {
            if let Some(owner) = words.insert((&word.entry, &word.name), &part.id)
                && *owner != part.id
            {
                errors.push(problem(
                    part,
                    *line,
                    format!(
                        "The word {} for {} already belongs to {owner}. Choose another word",
                        word.name, word.entry
                    ),
                ));
            }
        }
        for (line, item) in &part.provide {
            if let Kind::List {
                command: Some(command),
            } = &item.kind
                && let Some(owner) = crate::command_owner(command)
                    .or_else(|| commands.insert(command, part.id.as_str()))
            {
                errors.push(problem(
                    part,
                    *line,
                    format!(
                        "The command /{command} already belongs to {owner}. Choose another name"
                    ),
                ));
            }
            if item.id.starts_with("atoll.") || !public_names.insert(item.id.clone()) {
                errors.push(problem(
                    part,
                    *line,
                    format!("Choose an unused public name instead of {}", item.id),
                ));
            }
            if let Kind::Service { functions, .. } | Kind::Game { functions, .. } = &item.kind {
                for function in functions.keys() {
                    let id = format!("{}.{function}", item.id);
                    if !crate::qualified(&id) || !public_names.insert(id.clone()) {
                        errors.push(problem(part,*line,format!("Choose a distinct dotted function name of up to 96 bytes instead of {id}")));
                    }
                }
            }
            if let Some((owner, _)) = owners.insert(item.id.as_str(), (&part.id, &item.kind)) {
                errors.push(problem(
                    part,
                    *line,
                    format!("{} already belongs to {owner}", item.id),
                ));
            }
            if matches!(item.kind, Kind::Operation {}) && !tools.insert(item.id.replace('.', "_")) {
                errors.push(problem(
                    part,
                    *line,
                    "Choose a distinct name for this operation's MCP tool",
                ));
            }
            if let Kind::Pack { target } = &item.kind
                && !assets.insert(target)
            {
                errors.push(problem(
                    part,
                    *line,
                    format!("Choose one owner for pack file {target}"),
                ));
            }
        }
    }
    let mut graph = BTreeMap::new();
    let mut providers = BTreeMap::new();
    for part in parts {
        if let Some(alias) = &part.stands_in
            && (available.contains_key(&alias.id)
                || providers
                    .insert(alias.id.as_str(), (part.id.as_str(), &alias.version))
                    .is_some())
        {
            errors.push(problem(
                part,
                1,
                format!("Choose one provider of {}", alias.id),
            ));
        }
    }
    let mut sources = BTreeMap::new();
    let mut bindings: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for part in parts {
        let mut deps = BTreeSet::new();
        for (n, dep) in &part.require {
            let (provider, version) = if let Some(version) = available.get(&dep.id) {
                (dep.id.as_str(), *version)
            } else if let Some(candidate) = providers.get(dep.id.as_str()) {
                *candidate
            } else {
                errors.push(problem(
                    part,
                    *n,
                    format!("Add required part {} {}", dep.id, dep.version),
                ));
                continue;
            };
            deps.insert(provider);
            if !dep.version.matches(version) {
                errors.push(problem(
                    part,
                    *n,
                    format!("{} needs {}, found {version}", dep.id, dep.version),
                ));
            }
            if let Some(git) = &dep.git
                && let Some(old) = sources.insert(provider.to_owned(), git.clone())
                && old != *git
            {
                errors.push(problem(
                    part,
                    *n,
                    format!("Choose one pinned source for {}", dep.id),
                ));
            }
        }
        let mut check = |n, id: &str, expected: &str| {
            let valid = (expected == "type"
                && host.get(id).is_some_and(|item| {
                    item.kind == crate::HostKind::Type
                        && item.right.as_ref().is_none_or(|r| part.rights.contains(r))
                }))
                || owners.get(id).is_some_and(|(owner, kind)| {
                    (*owner == &part.id || (expected != "state" && deps.contains(owner.as_str())))
                        && matches!(
                            (expected, kind),
                            ("recipe", Kind::Recipe {})
                                | ("state", Kind::State { .. })
                                | ("type", Kind::Type {})
                        )
                });
            if !valid {
                let message = if expected == "state" {
                    format!("Declare {id} as state owned by this part")
                } else {
                    format!("Declare {id} as a {expected} here or in a direct dependency")
                };
                errors.push(problem(part, n, message));
            }
        };
        for (n, word) in &part.words {
            check(*n, &word.entry, "type");
        }
        for (n, item) in &part.provide {
            match &item.kind {
                Kind::State { key, .. } => {
                    for id in key.iter().filter_map(|field| field.definition.as_ref()) {
                        check(*n, id, "type");
                    }
                }
                Kind::Service {
                    definitions,
                    functions,
                } => {
                    for id in definitions {
                        check(*n, id, "type");
                    }
                    for read in functions.values().flat_map(|f| f.reads.values()) {
                        check(*n, &read.state, "state");
                    }
                }
                Kind::Game { settings, .. } => check(*n, settings, "type"),
                _ => {}
            }
        }
        for (n, change) in &part.replace {
            check(*n, &change.recipe, "recipe");
            check(*n, &change.with, "recipe");
        }
        for (n, change) in &part.replace {
            if bindings
                .entry(change.recipe.clone())
                .or_default()
                .insert(change.step.clone(), change.with.clone())
                .is_some()
            {
                errors.push(problem(
                    part,
                    *n,
                    format!(
                        "Choose one replacement for {}.{}",
                        change.recipe, change.step
                    ),
                ));
            }
        }
        graph.insert(part.id.as_str(), deps);
    }
    let order = match ordered(graph) {
        Ok(ids) => ids.into_iter().map(str::to_owned).collect(),
        Err(ids) => {
            for part in parts.iter().filter(|p| ids.contains(p.id.as_str())) {
                for (line, dep) in &part.require {
                    let provider = providers
                        .get(dep.id.as_str())
                        .map_or(dep.id.as_str(), |p| p.0);
                    if ids.contains(provider) {
                        errors.push(problem(
                            part,
                            *line,
                            format!("A dependency cycle blocks startup through {}", dep.id),
                        ));
                    }
                }
            }
            vec![]
        }
    };
    if errors.is_empty() {
        Ok(Resolution {
            versions: available
                .into_iter()
                .map(|(id, v)| (id.clone(), v.clone()))
                .collect(),
            order,
            providers: providers
                .into_iter()
                .map(|(alias, (id, _))| (alias.to_owned(), id.to_owned()))
                .collect(),
            sources,
            bindings,
        })
    } else {
        Err(errors.finish())
    }
}

fn problem(part: &Manifest, line: usize, message: impl Into<String>) -> Problem {
    Problem::new(&format!("{}/part.toml", part.id), line, message)
}

// Kahn's algorithm, with a stable tie break. Return all blocked vertices.
pub(crate) fn ordered<'a>(
    mut graph: BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> Result<Vec<&'a str>, BTreeSet<&'a str>> {
    let mut ready = BTreeSet::new();
    let mut users = BTreeMap::<_, Vec<_>>::new();
    for (&id, deps) in &graph {
        if deps.is_empty() {
            ready.insert(id);
        }
        for &dep in deps {
            users.entry(dep).or_default().push(id);
        }
    }
    let mut order = Vec::with_capacity(graph.len());
    while let Some(id) = ready.pop_first() {
        graph.remove(id);
        order.push(id);
        for &user in users.get(id).into_iter().flatten() {
            if let Some(deps) = graph.get_mut(user)
                && deps.remove(id)
                && deps.is_empty()
            {
                ready.insert(user);
            }
        }
    }
    if graph.is_empty() {
        Ok(order)
    } else {
        Err(graph.into_keys().collect())
    }
}
