//! Resolve a proposed set, never the active installation. There is no
//! "last one wins" or registry lookup. Missing optional integrations are
//! visible to the caller, including in an offline installation.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Git, Kind, Manifest, Problem};

/// A deterministic plan for a compatible set of exact versions.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Resolution {
    /// Dependencies precede their consumers. Ties use the permanent ID.
    pub order: Vec<String>,
    /// One exact release per identity.
    pub versions: BTreeMap<String, semver::Version>,
    /// Part and missing optional prerequisite.
    pub skipped: Vec<(String, String)>,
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
    let mut errors = Vec::new();
    let mut available = BTreeMap::new();
    let mut owners = BTreeMap::new();
    let mut assets = BTreeSet::new();
    let mut tools = BTreeSet::new();
    for part in parts {
        if available.insert(&part.id, &part.version).is_some() {
            errors.push(problem(part, 1, "Choose one version of this part"));
        }
        for (line, item) in &part.provide {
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
    let mut skipped = vec![];
    let mut sources = BTreeMap::new();
    let mut bindings: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for part in parts {
        let mut deps = BTreeSet::new();
        for (n, dep) in &part.require {
            let Some(version) = available.get(&dep.id) else {
                if dep.optional {
                    skipped.push((part.id.clone(), dep.id.clone()));
                } else {
                    errors.push(problem(
                        part,
                        *n,
                        format!("Add required part {} {}", dep.id, dep.version),
                    ));
                }
                continue;
            };
            deps.insert(dep.id.as_str());
            if !dep.version.matches(version) {
                errors.push(problem(
                    part,
                    *n,
                    format!("{} needs {}, found {version}", dep.id, dep.version),
                ));
            }
            if let Some(git) = &dep.git
                && let Some(old) = sources.insert(dep.id.clone(), git.clone())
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
            let valid = owners.get(id).is_some_and(|(owner, kind)| {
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
        for (n, item) in &part.provide {
            match &item.kind {
                Kind::State {
                    per_enrolment: Some(id),
                    ..
                } => check(*n, id, "type"),
                Kind::Service { definitions, state } => {
                    for id in definitions.iter().filter(|id| !id.starts_with("atoll.")) {
                        check(*n, id, "type");
                    }
                    for id in state {
                        check(*n, id, "state");
                    }
                }
                Kind::Game { settings, recipe } => {
                    check(*n, settings, "type");
                    check(*n, recipe, "recipe");
                }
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
                    if ids.contains(dep.id.as_str()) {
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
    skipped.sort();
    errors.sort();
    if errors.is_empty() {
        Ok(Resolution {
            versions: available
                .into_iter()
                .map(|(id, v)| (id.clone(), v.clone()))
                .collect(),
            order,
            skipped,
            sources,
            bindings,
        })
    } else {
        Err(errors)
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
