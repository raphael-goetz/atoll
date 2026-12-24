use std::collections::{BTreeMap, BTreeSet};

use super::*;

#[derive(Deserialize)]
struct Manifest {
    release: String,
    environment: String,
    digest: String,
    content: BTreeMap<String, Pin>,
    artifacts: BTreeMap<String, String>,
    compatibility: Build,
}

#[derive(Deserialize)]
struct Pin {
    key: String,
    revision: u64,
    schema: String,
    schema_version: u32,
}

#[derive(Deserialize)]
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
        "Both environments use the same runtime and approval settings.".into()
    } else {
        format!("Destination changes · {}", differences.join(", "))
    }
}

#[component]
pub(super) fn Transfer(env: Environment, history: Vec<Deployment>) -> Element {
    let mut selected = use_signal(String::new);
    let mut restore = use_signal(|| false);
    let sources = history
        .iter()
        .filter(|d| !restore() || d.generation < env.generation)
        .collect::<Vec<_>>();
    let release = sources
        .iter()
        .find(|d| d.release_id == selected())
        .or_else(|| sources.first())
        .copied();
    let options = sources
        .iter()
        .map(|d| {
            Choice::new(
                &d.release_id,
                format!(
                    "Generation {} · {} entries · {} artifacts",
                    d.generation, d.entries, d.artifacts
                ),
            )
        })
        .collect::<Vec<_>>();
    rsx! {
        div { class: "k-stack",
            atoll_ui::SegmentedControl { id: "kr-transfer", label: "Release action",
                options: vec![Choice::new("promote", "Promote"), Choice::new("restore", "Restore")],
                selected: if restore() { "restore" } else { "promote" },
                on_select: move |name| restore.set(name == "restore")
            }
            if let Some(release) = release {
                Select { id: "kraken-source", label: "Retained release", value: release.release_id.clone(),
                    options, on_select: move |value| selected.set(value) }
                for source in [release.clone()] {
                    Snapshot {
                        key: "{source.release_id}-{restore}", env: env.clone(),
                        release: source, restore: restore()
                    }
                }
            } else {
                p { "No earlier release is retained for this environment." }
            }
        }
    }
}

#[component]
fn Snapshot(env: Environment, release: Deployment, restore: bool) -> Element {
    let cms = use_context::<Cms>();
    let mut partial = use_signal(|| false);
    let mut entries = use_signal(BTreeSet::<String>::new);
    let mut destination = use_signal(|| match env.name.as_str() {
        "dev" => "staging".to_owned(),
        "staging" => "production".to_owned(),
        _ => "dev".to_owned(),
    });
    let id = release.release_id.clone();
    let mut load = use_resource(move || {
        let input = json!({"release_id": id});
        async move { decode::<Manifest>(cms.read("release.get", input).await?) }
    });
    let state = load.read();
    let manifest = match state.as_ref() {
        Some(Ok(m))
            if m.release == release.release_id
                && m.digest == release.digest
                && m.environment == env.name =>
        {
            m
        }
        Some(Ok(_)) => {
            return rsx! { p { role: "alert", "This release changed. Refresh releases to continue." } };
        }
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", class: "ui-field-error", "{error.message}" }
                Button { label: "Retry manifest", on_press: move |_| load.restart() }
            };
        }
        None => return rsx! { p { role: "status", "Loading pinned content…" } },
    };
    let build = &manifest.compatibility;
    let choices = cms
        .envs
        .iter()
        .copied()
        .filter(|&name| name != env.name)
        .map(|name| Choice::new(name, crate::kraken::environment_label(name)))
        .collect::<Vec<_>>();
    rsx! {
        div { class: "k-stack",
            p { "Source · {env.name} · " code { "{manifest.release}" } }
            p { "Snapshot " code { "{manifest.digest}" } }
            details { class: "ui-disclosure",
                summary { "Pinned entries and artifacts" }
                div { class: "ui-stack",
                    p { "Built with {build.compiler} for {build.target}" }
                    if let Some(allocation) = &build.allocation { p { "Allocation " code { "{allocation}" } } }
                    for (name, hash) in &manifest.artifacts {
                        p { key: "{name}", "{name} · " code { "{hash}" } }
                    }
                    for (id, pin) in &manifest.content {
                        p { key: "{id}", "{pin.key} · r{pin.revision} · {pin.schema} v{pin.schema_version}" }
                    }
                }
            }
            if restore {
                p { "Open a locked restore draft for review in {env.name}. Publishing it advances the generation and preserves intervening history." }
                Button { label: "Restore selected entries only", pressed: partial(),
                    on_press: move |_| partial.toggle() }
                if partial() {
                    p { "Choose pins to copy. Other entries keep their current revisions." }
                    div { class: "ui-row", role: "group", aria_label: "Entries to restore",
                        for (id, pin) in &manifest.content {
                            Button { key: "{id}", label: "{pin.key} · r{pin.revision}", pressed: entries.read().contains(id),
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
                }
                if partial() && entries.read().is_empty() {
                    p { class: "ui-field-help", "Select at least one entry." }
                } else {
                    Confirm { target: env.clone(),
                        action: Action::Restore { release: release.release_id, digest: release.digest,
                            entries: if partial() { Some(entries()) } else { None } },
                        on_done: move |result| open_draft(cms, result)
                    }
                }
            } else {
                Select { id: "kraken-target", label: "Promote to", value: destination(),
                    options: choices, on_select: move |value| destination.set(value) }
                for name in [destination()] {
                    Destination { key: "{name}", name, source: env.clone(), release: release.clone(),
                        target: build.target.clone(), required: build.required_capabilities.clone() }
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
            h4 { "Effective overrides" }
            p { {overrides(&source.settings, &destination.settings)} }
            p { "Entry revisions, artifacts and build pins stay unchanged." }
            div { class: "k-grid",
                {source.summary()}
                {destination.summary()}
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
