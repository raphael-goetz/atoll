//! Revision-local marker drafts. No canvas or GPU is needed to edit the list.

mod editor;
mod model;
mod overlay;

use std::rc::Rc;

use atoll_types::{ApiError, ErrorCode, Plan};
use atoll_ui::{Button, ButtonVariant, ControlSize, Modal, ModalKind, TextField, TextKind};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::workspace::Session;
use editor::Editor;
use model::{Draft, Kind, Layers, Metadata, Position, Shape};
pub(super) use overlay::Overlay;

const OPERATION: &str = "map.markers";
const KINDS: [Kind; 3] = [Kind::Marker, Kind::Spawn, Kind::Region];

fn coordinate(p: &Position) -> String {
    let [x, y, z] = p.xyz;
    format!("{} · {x}, {y}, {z}", p.dimension)
}

fn entries(layers: &Layers) -> Vec<(Kind, String, String, bool)> {
    let mut list = Vec::new();
    for (id, marker) in &layers.markers {
        let visibility = if marker.public {
            "Visible to players"
        } else {
            "Private"
        };
        let detail = format!(
            "{} · {visibility} · {}",
            marker.label,
            coordinate(&marker.position)
        );
        list.push((Kind::Marker, id.clone(), detail, true));
    }
    for (id, spawn) in &layers.spawns {
        let team = spawn.team.as_deref().unwrap_or("No team");
        let detail = format!(
            "{} · {team} · {} · Yaw {}° · Pitch {}°",
            spawn.purpose,
            coordinate(&spawn.position),
            spawn.yaw,
            spawn.pitch
        );
        list.push((Kind::Spawn, id.clone(), detail, true));
    }
    for (id, region) in &layers.regions {
        let (shape, editable) = match &region.shape {
            Shape::Cuboid { bounds } => (format!("{:?} to {:?}", bounds.min, bounds.max), true),
            Shape::Polygon {
                vertices,
                min_y,
                max_y,
            } => (
                format!(
                    "Polygon · {} corners · Y {min_y} to {max_y} · Read only",
                    vertices.len()
                ),
                false,
            ),
        };
        let detail = format!(
            "{} · {shape} · Priority {}",
            region.dimension, region.priority
        );
        list.push((Kind::Region, id.clone(), detail, editable));
    }
    list
}

#[component]
fn EntryList(
    layers: Signal<Layers>,
    writable: bool,
    on_edit: EventHandler<Draft>,
    on_delete: EventHandler<(Kind, String)>,
    on_locate: Option<EventHandler<(String, [f64; 3])>>,
) -> Element {
    let items = entries(&layers.read());
    rsx! {
        if items.is_empty() {
            p { class: "ui-caption", "No markers, spawns or regions in this revision." }
        } else {
            ul { class: "ui-stack", aria_label: "Map markers, spawns and regions",
                for (kind, id, summary, editable) in items {
                    li { key: "{kind.label()}-{id}",
                        strong { "{kind.label()} · {id}" }
                        p { {summary} }
                        if let Some(locate) = on_locate.filter(|_| editable) {
                            Button { label: "Go to {kind.label()} {id}", size: ControlSize::Small,
                                variant: ButtonVariant::Quiet,
                                on_press: {
                                    let id = id.clone();
                                    move |_| {
                                        if let Some(location) = layers.read().location(kind, &id) {
                                            locate.call(location);
                                        }
                                    }
                                },
                            }
                        }
                        if writable && editable {
                            div { class: "ui-row",
                                Button { label: "Edit {kind.label()} {id}", size: ControlSize::Small,
                                    on_press: {
                                        let id = id.clone();
                                        move |_| {
                                            if let Some(item) = layers.read().edit(kind, &id) { on_edit.call(item); }
                                        }
                                    },
                                }
                                Button { label: "Delete {kind.label()} {id}", size: ControlSize::Small,
                                    variant: ButtonVariant::Quiet, on_press: move |_| on_delete.call((kind, id.clone())) }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Deserialize)]
struct Saved {
    revision: String,
}

#[derive(Clone)]
struct Review {
    plan: Plan,
    input: Value,
}

fn input(layers: &Layers, map: &str, branch: &str, revision: &str) -> Value {
    let mut value = json!(layers);
    value["map"] = json!(map);
    value["branch"] = json!(branch);
    value["revision"] = json!(revision);
    value
}

fn diagnostic(error: &ApiError) -> String {
    if error.code == ErrorCode::Conflict {
        return "The branch or plan changed. Your edits are still staged. Reopen the current revision before merging changes.".into();
    }
    let paths = error.field_paths();
    if paths.is_empty() {
        error.message.clone()
    } else {
        format!("{} · {}", paths.join(", "), error.message)
    }
}

// Validation uses JSON Pointer. Stable IDs can themselves contain "/" or "~".
fn problem_entry(error: &ApiError, layers: &Layers) -> Option<Draft> {
    error.field_paths().into_iter().find_map(|path| {
        let mut parts = path.strip_prefix('/')?.split('/');
        let collection = parts.next()?;
        let kind = KINDS.into_iter().find(|k| k.collection() == collection)?;
        let id = parts.next()?.replace("~1", "/").replace("~0", "~");
        layers.edit(kind, &id)
    })
}

// Check the v1 GameField namespaces locally too, so an offline draft cannot
// silently remove a target still used by a game, an objective or a region.
fn reference(metadata: &Value, layers: &Layers, kind: Kind, id: &str) -> Option<String> {
    let matches = |field: &Value| field["type"] == kind.label() && field["value"] == id;
    for (name, field) in metadata["fields"].as_object().into_iter().flatten() {
        if matches(field) {
            return Some(format!("game field {name}"));
        }
    }
    for (objective, item) in metadata["objectives"].as_object().into_iter().flatten() {
        for (name, field) in item["fields"].as_object().into_iter().flatten() {
            if matches(field) {
                return Some(format!("objective {objective}, field {name}"));
            }
        }
    }
    for (region, item) in &layers.regions {
        if kind == Kind::Region && region == id {
            continue;
        }
        for (name, field) in &item.rules {
            if matches(field) {
                return Some(format!("region {region}, rule {name}"));
            }
        }
    }
    None
}

fn changes(original: &Layers, staged: &Layers) -> Vec<String> {
    let before = json!(original);
    let after = json!(staged);
    let mut diff = Vec::new();
    for kind in KINDS {
        let name = kind.collection();
        let old = &before[name];
        let new = &after[name];
        for (id, value) in old.as_object().into_iter().flatten() {
            if new[id].is_null() {
                diff.push(format!("Delete {} {id}", kind.label()));
            } else if new[id] != *value {
                diff.push(format!("Update {} {id}", kind.label()));
            }
        }
        for id in new.as_object().into_iter().flat_map(|items| items.keys()) {
            if old[id].is_null() {
                diff.push(format!("Add {} {id}", kind.label()));
            }
        }
    }
    diff
}

#[component]
pub(super) fn Inspector(
    metadata: Rc<Value>,
    dimension: String,
    picked: Option<[i32; 3]>,
    writable: bool,
    can_save: bool,
    map: String,
    branch: String,
    revision: String,
    on_saved: EventHandler<String>,
    on_preview: Option<EventHandler<Value>>,
    on_locate: Option<EventHandler<(String, [f64; 3])>>,
) -> Element {
    let session = use_context::<Session>();
    // The parent keys the inspector by map, branch and immutable revision.
    let source = use_hook(|| {
        Metadata::deserialize(metadata.as_ref())
            .ok()
            .filter(|m| m.version == 1)
            .map(Rc::new)
    });
    let Some(source) = source else {
        return rsx! { p { role: "alert", "This metadata version could not be opened safely." } };
    };
    let mut layers = use_signal(|| source.layers.clone());
    let mut editing = use_signal(|| None::<Draft>);
    let mut pending = use_signal(|| false);
    let mut review = use_signal(|| None::<Review>);
    let mut failure = use_signal(|| None::<ApiError>);
    let mut announcement = use_signal(String::new);
    let dirty = *layers.read() != source.layers;
    let locked = pending() || review.read().is_some();
    let connected = session.connected();
    let preview = use_callback(move |message: &'static str| {
        editing.set(None);
        failure.set(None);
        announcement.set(message.into());
        if let Some(send) = on_preview {
            send.call(json!(&*layers.read()));
        }
    });
    let plan = {
        let (map, branch, revision) = (map.clone(), branch.clone(), revision.clone());
        move |_| {
            if !writable
                || !can_save
                || !session.connected()
                || *pending.peek()
                || review.peek().is_some()
            {
                return;
            }
            let input = input(&layers.peek(), &map, &branch, &revision);
            pending.set(true);
            failure.set(None);
            let client = (session.client)();
            spawn(async move {
                match client.plan(OPERATION, &input).await {
                    Ok(plan) => review.set(Some(Review { plan, input })),
                    Err(err) if err.code == ErrorCode::Unauthorized => session.expired.call(()),
                    Err(err) => failure.set(Some(err)),
                }
                pending.set(false);
            });
        }
    };
    let apply = move |_| {
        if !writable || !can_save || !session.connected() || *pending.peek() {
            return;
        }
        let Some(Review { plan, input }) = review() else {
            return;
        };
        pending.set(true);
        failure.set(None);
        let client = (session.client)().confirm(&plan.digest);
        spawn(async move {
            let result = client
                .apply::<Saved>(OPERATION, &input, plan.plan_id, None)
                .await;
            pending.set(false);
            match result {
                Ok(response) => {
                    review.set(None);
                    announcement.set("Map metadata saved.".into());
                    on_saved.call(response.output.revision);
                }
                Err(err) if err.code == ErrorCode::Unauthorized => session.expired.call(()),
                Err(err) => {
                    // Reuse the exact plan and idempotency key on uncertain outcomes.
                    if !err.retryable {
                        review.set(None);
                    }
                    failure.set(Some(err));
                }
            }
        });
    };
    rsx! {
        section { class: "ui-stack", aria_labelledby: "map-marker-heading",
            h3 { id: "map-marker-heading", "Markers, spawns and regions" }
            p { role: "status", "{announcement}" }
            if !writable {
                p { class: "ui-caption", "Read only. Editing requires write access to the current branch revision." }
            } else if !can_save {
                p { class: "ui-caption", id: "map-draft-only",
                    "Draft only. The map.markers operation is unavailable in this scope. Copy staged edits before leaving this page."
                }
            }
            if let Some(initial) = editing().filter(|_| writable) {
                Editor {
                    initial, source: source.clone(), dimension, picked, layers,
                    on_stage: move |_| preview.call(if can_save { "Edit staged. Review and save to create a revision." } else { "Edit staged. Copy the updated draft before leaving." }),
                    on_cancel: move |_| editing.set(None),
                }
            } else if writable {
                div { class: "ui-row",
                    for kind in KINDS {
                        Button { key: "{kind.label()}", label: "Add {kind.label()}", disabled: locked, size: ControlSize::Small,
                            on_press: {
                                let dimension = dimension.clone();
                                move |_| editing.set(Some(Draft::new(kind, dimension.clone(), picked)))
                            },
                        }
                    }
                }
                if dirty {
                    if !can_save {
                        if let Ok(document) = serde_json::to_string_pretty(&input(&layers.read(), &map, &branch, &revision)) {
                            TextField {
                                id: "map-draft-export", label: "Staged map.markers input (JSON)",
                                value: document, kind: TextKind::Multiline, read_only: true, on_edit: |_| {},
                                hint: "Select all and copy this draft for an operator. It has not been saved or validated by the server.",
                            }
                        }
                    } else if !connected { p { role: "status", "Reconnect to review and save these edits." } }
                    div { class: "ui-row",
                        Button { label: "Review changes", variant: ButtonVariant::Primary, disabled: !connected || !can_save,
                            described_by: (!can_save).then(|| "map-draft-only".to_owned()),
                            pending: pending().then(|| "Checking changes".to_owned()), on_press: plan }
                        Button { label: "Discard changes", disabled: locked,
                            on_press: {
                                let source = source.clone();
                                move |_| {
                                    layers.set(source.layers.clone());
                                    preview.call("Staged changes discarded.");
                                }
                            },
                        }
                    }
                }
            }
            if review.read().is_none() {
                if let Some(err) = failure() {
                    p { class: "ui-field-error", role: "alert", "{diagnostic(&err)}" }
                    if writable && !locked && editing.read().is_none() {
                        if let Some(draft) = problem_entry(&err, &layers.read()) {
                            Button { label: "Fix {draft.kind.label()} {draft.id}",
                                on_press: move |_| editing.set(Some(draft.clone())) }
                        }
                    }
                }
            }
            EntryList { layers, writable: writable && !locked && editing.read().is_none(), on_locate,
                on_edit: move |item| editing.set(Some(item)),
                on_delete: move |(kind, id): (Kind, String)| {
                    if let Some(target) = reference(&metadata, &layers.read(), kind, &id) {
                        failure.set(Some(ApiError::new(ErrorCode::InvalidInput,
                            format!("Cannot delete {id}. Remove the reference from {target} first."))));
                        return;
                    }
                    layers.write().remove(kind, &id);
                    preview.call(if can_save { "Deletion staged. Review and save or discard changes." } else { "Deletion staged. Copy the updated draft before leaving." });
                },
            }
            if let Some(item) = review().filter(|_| writable && can_save) {
                Modal { id: "map-marker-review", title: "Review map changes", kind: ModalKind::Confirmation,
                    pending: pending(), on_dismiss: move |_| review.set(None),
                    actions: rsx! {
                        Button { label: "Save revision", disabled: !connected, variant: ButtonVariant::Primary,
                            pending: pending().then(|| "Saving revision".to_owned()), on_press: apply }
                    },
                    div { class: "ui-stack",
                        p { "Map {map} · Branch {branch}" }
                        p { "Create a new revision from " code { {revision} } ". The previous revision stays intact." }
                        ul {
                            for change in changes(&source.layers, &layers.read()) { li { {change} } }
                        }
                        for warning in item.plan.impact.warnings { p { {warning} } }
                        if let Some(err) = failure() {
                            p { role: "alert", "{diagnostic(&err)} Retry this save to recover the receipt." }
                        }
                        if !connected { p { role: "status", "Reconnect to save." } }
                        p { class: "ui-caption", "Expires · {item.plan.expires_at}" }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
