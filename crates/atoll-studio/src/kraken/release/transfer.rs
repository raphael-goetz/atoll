use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use super::*;

#[derive(Deserialize, PartialEq)]
pub(super) struct Manifest {
    pub(super) release: String,
    pub(super) environment: String,
    pub(super) digest: String,
    generation: u64,
    parent: Option<String>,
    content: BTreeMap<String, Pin>,
    artifacts: BTreeMap<String, String>,
    compatibility: Build,
}

impl Manifest {
    pub(super) fn deployment(&self) -> Deployment {
        Deployment {
            release_id: self.release.clone(),
            generation: self.generation,
            parent: self.parent.clone(),
            digest: self.digest.clone(),
            entries: self.content.len(),
            artifacts: self.artifacts.len(),
        }
    }

    pub(super) fn names(&self, changes: Option<&Value>) -> String {
        let names = match changes {
            None => self
                .content
                .values()
                .take(3)
                .map(|p| p.key.as_str())
                .collect::<Vec<_>>(),
            Some(rows) => rows
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    if row["kind"] == "revision" {
                        self.content
                            .get(row["id"].as_str()?)
                            .map(|pin| pin.key.as_str())
                    } else if row["kind"] == "key" && row["after"].is_null() {
                        row["before"]["value"].as_str()
                    } else {
                        None
                    }
                })
                .take(3)
                .collect(),
        };
        names
            .into_iter()
            .map(|key| crate::kraken::title(key, &Value::Null))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Deserialize, PartialEq)]
struct Pin {
    key: String,
    revision: u64,
    schema: String,
    schema_version: u32,
}

#[derive(Deserialize, PartialEq)]
struct Build {
    compiler: String,
    target: String,
    required_capabilities: Vec<String>,
    allocation: Option<String>,
}

fn overrides(source: &Settings, destination: &Settings) -> String {
    let differences = [
        (source.target != destination.target, "runtime target"),
        (
            source.capabilities != destination.capabilities,
            "capabilities",
        ),
        (source.review != destination.review, "approval rules"),
    ]
    .into_iter()
    .filter_map(|(changed, name)| changed.then_some(name))
    .collect::<Vec<_>>();
    if differences.is_empty() {
        "Both places use the same runtime and approval settings.".into()
    } else {
        format!("Different here · {}", differences.join(", "))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ChoiceOfChanges {
    All,
    Some,
    AnotherEnvironment,
}

#[component]
pub(super) fn Transfer(
    env: Environment,
    release: Deployment,
    manifest: Rc<Manifest>,
    publisher: Option<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut choice = use_signal(|| None::<ChoiceOfChanges>);
    let mut entries = use_signal(BTreeSet::<String>::new);
    let mut limit = use_signal(|| 30usize);
    let mut search = use_signal(String::new);
    let mut destination = use_signal(|| {
        let suggested = if env.name == "dev" {
            "staging"
        } else {
            "production"
        };
        cms.envs
            .iter()
            .copied()
            .filter(|name| *name != env.name)
            .min_by_key(|name| *name != suggested)
            .unwrap_or_default()
            .to_owned()
    });
    let build = &manifest.compatibility;
    let query = search.read().trim().to_lowercase();
    let mut filtered = manifest
        .content
        .iter()
        .filter(|(_, pin)| {
            query.is_empty()
                || pin.key.to_lowercase().contains(&query)
                || crate::kraken::title(&pin.key, &Value::Null)
                    .to_lowercase()
                    .contains(&query)
        })
        .collect::<Vec<_>>();
    filtered.sort_by_key(|(_, pin)| &pin.key);
    let partial = choice() == Some(ChoiceOfChanges::Some);
    let full = choice() == Some(ChoiceOfChanges::All);
    let other = choice() == Some(ChoiceOfChanges::AnotherEnvironment);
    let mut toggle = move |intent| choice.set((choice() != Some(intent)).then_some(intent));
    let can_restore = cms.can("release.restore") && release.generation < env.generation;
    rsx! {
        div { class: "kr-stack",
            div { class: "ui-row",
                if can_restore {
                    Button { label: "Go back to this version", pressed: full,
                        on_press: move |_| toggle(ChoiceOfChanges::All) }
                    if !manifest.content.is_empty() {
                        Button { label: "Bring back single things", pressed: partial,
                            on_press: move |_| toggle(ChoiceOfChanges::Some) }
                    }
                }
                if cms.can("release.promote") && !destination().is_empty() {
                    Button { label: "Send to…", pressed: other,
                        on_press: move |_| toggle(ChoiceOfChanges::AnotherEnvironment) }
                }
            }
            if full || partial {
                p { "You can check the changes before publishing. Later versions stay in your history." }
                if partial {
                    p { "Choose what to bring back. Everything else keeps its current version." }
                    if manifest.content.len() > 10 {
                        TextField { id: "kr-restore-find", label: "Find something to bring back", value: search(),
                            on_edit: move |v| { search.set(v); limit.set(30); } }
                    }
                    div { class: "ui-row", role: "group", aria_label: "Things to bring back",
                        for (id, pin) in filtered.iter().take(limit()).copied() {
                            Button { key: "{id}", label: crate::kraken::title(&pin.key, &Value::Null),
                                pressed: entries.read().contains(id),
                                on_press: {
                                    let id = id.clone();
                                    move |_| {
                                        let mut set = entries.write();
                                        if !set.remove(&id) { set.insert(id.clone()); }
                                    }
                                }
                            }
                        }
                    }
                    if filtered.len() > limit() {
                        Button { label: "Show more", on_press: move |_| limit += 30 }
                    }
                    if filtered.is_empty() { p { "Nothing matches this search." } }
                    p { role: "status", "{entries.read().len()} selected" }
                }
                if !partial || !entries.read().is_empty() {
                    Confirm { target: env.clone(),
                        action: Action::Restore { release: release.release_id.clone(), digest: release.digest.clone(),
                            entries: partial.then(|| entries.read().clone()) },
                        on_done: move |result| open_draft(cms, result)
                    }
                }
            } else if other {
                Select { id: "kraken-target", label: "Where should this version go?", value: destination(),
                    options: cms.envs.iter().copied().filter(|&name| name != env.name)
                        .map(|name| Choice::new(name, environment_label(name))).collect(),
                    on_select: move |value| destination.set(value) }
                for name in [destination()] {
                    Destination { key: "{name}", name, source: env.clone(), release: release.clone(),
                        target: build.target.clone(), required: build.required_capabilities.clone() }
                }
            }
            details { class: "ui-disclosure",
                summary { "Files and revisions" }
                div { class: "kr-stack",
                    if let Some(id) = publisher {
                        CopyField { label: "Published by", value: id, compact: true }
                    }
                    CopyField { label: "Version", value: manifest.release.clone(), compact: true }
                    CopyField { label: "Snapshot", value: manifest.digest.clone(), compact: true }
                    p { "Built with {build.compiler} for {build.target} · {release.entries} entries · {release.artifacts} artifacts" }
                    if let Some(allocation) = &build.allocation {
                        CopyField { label: "Allocation", value: allocation.clone(), compact: true }
                    }
                    for (name, hash) in &manifest.artifacts {
                        p { key: "{name}", "{name} · " code { "{hash}" } }
                    }
                    for (id, pin) in &manifest.content {
                        p { key: "{id}", "{pin.key} · r{pin.revision} · {pin.schema} v{pin.schema_version}" }
                    }
                }
            }
        }
    }
}

fn open_draft(cms: Cms, result: Value) {
    if let (Some(environment), Some(draft)) =
        (result["environment"].as_str(), result["draft_id"].as_str())
    {
        cms.go_in(
            environment.to_owned(),
            View::Review {
                draft: draft.to_owned(),
            },
        );
    }
}

#[component]
fn Destination(
    name: String,
    source: Environment,
    release: Deployment,
    target: String,
    required: Vec<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut load = use_resource(move || {
        let name = name.clone();
        async move { Environment::load(cms, &name).await }
    });
    let state = load.read();
    let destination = match state.as_ref() {
        Some(Ok(target)) => target,
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", class: "ui-field-error", "{error.message}" }
                Button { label: "Retry destination", on_press: move |_| load.restart() }
            };
        }
        None => return rsx! { p { role: "status", "Checking destination…" } },
    };
    let missing = required
        .into_iter()
        .filter(|cap| !destination.settings.capabilities.contains(cap))
        .collect::<Vec<_>>();
    rsx! {
        div { class: "k-stack",
            p { "You can check the same content and files before publishing them here." }
            p { {destination.settings.review.text()} }
            details { class: "ui-disclosure",
                summary { "Compare settings" }
                p { {overrides(&source.settings, &destination.settings)} }
                div { class: "k-grid",
                    {source.summary()}
                    {destination.summary()}
                }
            }
            if target != destination.settings.target {
                p { class: "ui-field-error", role: "alert", "This snapshot requires the {target} runtime." }
            } else if !missing.is_empty() {
                p { class: "ui-field-error", role: "alert", "Missing capabilities · " {missing.join(", ")} }
            } else {
                Confirm { target: destination.clone(),
                    action: Action::Promote { release: release.release_id, digest: release.digest },
                    on_done: move |result| open_draft(cms, result)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_summaries_use_the_new_key_and_keep_the_name_of_a_removal() {
        let manifest: Manifest = decode(json!({
            "release":"second", "generation":2, "parent":"first", "environment":"dev",
            "digest":"contents", "artifacts":{},
            "compatibility":{"compiler":"studio","target":"java","required_capabilities":[]},
            "content":{"blade":{"key":"reef:moon_blade", "revision":4,
                "schema":"atoll.item","schema_version":1}}
        }))
        .unwrap();
        let rows = json!([
            {"kind":"revision", "id":"blade", "after":{"value":4}},
            {"kind":"key", "id":"blade", "before":{"value":"reef:old_name"}, "after":{"value":"reef:moon_blade"}},
            {"kind":"revision", "id":"key", "before":{"value":7}, "after":null},
            {"kind":"key", "id":"key", "before":{"value":"reef:yellow_key"}, "after":null}
        ]);
        assert_eq!(manifest.names(None), "Moon blade");
        assert_eq!(manifest.names(Some(&rows)), "Moon blade, Yellow key");
        let reference = manifest.deployment();
        assert_eq!(reference.generation, 2);
        assert_eq!(reference.parent.as_deref(), Some("first"));
        assert_eq!(reference.entries, 1);
    }
}
