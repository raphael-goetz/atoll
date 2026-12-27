//! Revision-local marker drafts. No canvas or GPU is needed to edit the list.

mod editor;
mod model;
mod overlay;

use std::rc::Rc;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, Plan};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, Glyph, Tag, TagSize, TagTone, TextField, TextKind,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Selection;
use crate::workspace::Session;
use editor::Editor;
use model::{Draft, Kind, Layers, Metadata, Position, Shape};
pub(super) use overlay::Overlay;

pub(super) const OPERATION: &str = "map.metadata.update";
const KINDS: [Kind; 3] = [Kind::Marker, Kind::Spawn, Kind::Region];

fn tone(kind: Kind) -> TagTone {
    match kind {
        Kind::Marker => TagTone::Blue,
        Kind::Spawn => TagTone::Green,
        Kind::Region => TagTone::Amber,
    }
}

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
    selected: Option<(String, [i32; 3])>,
    writable: bool,
    on_edit: EventHandler<Draft>,
    on_delete: EventHandler<(Kind, String)>,
    on_locate: Option<EventHandler<(String, [f64; 3])>>,
) -> Element {
    let data = layers.read();
    let mut items = entries(&data)
        .into_iter()
        .map(|(kind, id, summary, editable)| {
            let hit = selected
                .as_ref()
                .is_some_and(|(dimension, block)| data.at_block(kind, &id, dimension, *block));
            (kind, id, summary, editable, hit)
        })
        .collect::<Vec<_>>();
    items.sort_by_key(|item| !item.4);
    rsx! {
        if items.is_empty() {
            p { class: "ui-pane-meta", "No markers, spawns or regions in this revision." }
        } else {
            ul { class: "ui-stack map-entries", aria_label: "Map markers, spawns and regions",
                for (kind, id, summary, editable, hit) in items {
                    li { key: "{kind.label()}-{id}", class: "ui-stack", "data-picked": hit.then_some("true"),
                        if hit { strong { "At this block" } }
                        div { class: "ui-row",
                            Tag { label: kind.label(), size: TagSize::Small, tone: tone(kind) }
                            code { "{id}" }
                        }
                        p { class: "ui-pane-meta", {summary} }
                        if editable && (writable || on_locate.is_some()) {
                            div { class: "ui-row",
                                if let Some(locate) = on_locate {
                                    Button { label: "Go to {kind.label()} {id}", size: ControlSize::Small,
                                        icon: Glyph::Map, icon_only: true,
                                        on_press: {
                                            let id = id.clone();
                                            move |_| {
                                                if let Some(location) = layers.read().location(kind, &id) {
                                                    locate.call(location);
                                                }
                                            }
                                        }
                                    }
                                }
                                if writable {
                                    Button { label: "Edit {kind.label()} {id}", size: ControlSize::Small,
                                        on_press: {
                                            let id = id.clone();
                                            move |_| {
                                                if let Some(item) = layers.read().edit(kind, &id) { on_edit.call(item); }
                                            }
                                        },
                                    }
                                    Button { label: "Delete {kind.label()} {id}", size: ControlSize::Small,
                                        icon: Glyph::Trash, icon_only: true, variant: ButtonVariant::Ghost,
                                        on_press: move |_| on_delete.call((kind, id.clone())) }
                                }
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

struct Review {
    plan: Plan,
    input: Value,
}

impl Review {
    async fn plan(client: &Client, input: Value) -> Result<Self, ApiError> {
        let plan = client.plan(OPERATION, &input).await?;
        Ok(Self { plan, input })
    }

    // Keep the exact reviewed input and plan ID across uncertain retries.
    async fn save(&self, client: Client) -> Result<String, ApiError> {
        let receipt = client
            .confirm(&self.plan.digest)
            .apply::<Saved>(OPERATION, &self.input, self.plan.plan_id, None)
            .await?;
        Ok(receipt.output.revision)
    }
}

// The operation replaces a whole document. Preserve even the fields outside
// the editor's typed projection, including teams, paths and model placements.
fn input(selection: &Selection, original: &Value, layers: &Layers) -> Value {
    let mut input = selection.input();
    let mut metadata = original.clone();
    metadata["markers"] = json!(layers.markers);
    metadata["spawns"] = json!(layers.spawns);
    metadata["regions"] = json!(layers.regions);
    input["metadata"] = metadata;
    input
}

fn newer_revision<'a>(error: &'a ApiError, base: &str) -> Option<&'a str> {
    let current = error.details["current_revision"].as_str()?;
    (error.code == ErrorCode::Conflict && super::digest(current) && current != base)
        .then_some(current)
}

fn diagnostic(error: &ApiError) -> String {
    if error.code == ErrorCode::Conflict {
        return format!(
            "{} Your draft is still staged. Review it again before saving.",
            error.message
        );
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
        let path = path
            .strip_prefix("/metadata/")
            .or_else(|| path.strip_prefix('/'))?;
        let mut parts = path.split('/');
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
fn DraftExport(selection: Selection, metadata: Rc<Value>, layers: Signal<Layers>) -> Element {
    let document = serde_json::to_string_pretty(&input(&selection, &metadata, &layers.read()));
    rsx! {
        details { class: "ui-disclosure",
            summary { "Export JSON" }
            if let Ok(value) = document {
                TextField {
                    id: "map-draft-export", label: "Unsaved map changes (JSON)",
                    value, kind: TextKind::Multiline, read_only: true, on_edit: |_| {},
                    hint: "Select all and copy the full draft, including the revision you started from.",
                }
            } else {
                p { role: "alert", "Could not encode this draft." }
            }
        }
    }
}

#[component]
fn RevisionConflict(
    selection: Selection,
    current: String,
    connected: bool,
    pending: bool,
    on_reload: EventHandler<()>,
) -> Element {
    let mut kept = use_signal(|| false);
    rsx! {
        div { class: "ui-stack", id: "map-conflict",
            div { role: if kept() { "status" } else { "alert" },
                strong { "Branch {selection.branch} changed" }
                p { "Someone saved a newer version while you were editing." }
                atoll_ui::page::Details { label: "Technical details", error:true,
                    atoll_ui::page::CopyField { label: "Your starting version", value: selection.revision.clone(), compact: true }
                    atoll_ui::page::CopyField { label: "Newer version", value: current, compact: true }
                }
                if kept() {
                    p { "Draft kept on this page. Export it before leaving." }
                } else {
                    p { "Your edits are still staged. Export the JSON to keep a copy. Reloading discards this draft." }
                }
            }
            div { class: "ui-row",
                if !kept() {
                    Button { label: "Keep draft", variant: ButtonVariant::Primary, disabled: pending,
                        on_press: move |_| kept.set(true) }
                }
                Button { label: "Discard draft and reload latest", disabled: !connected,
                    pending: pending.then(|| "Reloading".to_owned()), on_press: on_reload }
            }
        }
    }
}

#[component]
pub(super) fn Inspector(
    metadata: Rc<Value>,
    dimension: String,
    picked: Option<[i32; 3]>,
    writable: bool,
    selection: Selection,
    on_open_revision: EventHandler<String>,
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
    let mut review = use_signal(|| None::<Rc<Review>>);
    let mut newer = use_signal(|| None::<String>);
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
    let report = use_callback({
        let revision = selection.revision.clone();
        move |err: ApiError| {
            if err.code == ErrorCode::Unauthorized {
                session.expired.call(());
            } else if let Some(head) = newer_revision(&err, &revision) {
                review.set(None);
                announcement.set(String::new());
                newer.set(Some(head.to_owned()));
            } else {
                if !err.retryable || err.code == ErrorCode::Conflict {
                    review.set(None);
                }
                failure.set(Some(err));
            }
        }
    });
    let reload = {
        let selection = selection.clone();
        move |_| {
            if *pending.peek() || !session.connected() {
                return;
            }
            pending.set(true);
            failure.set(None);
            let selection = selection.clone();
            let client = (session.client)();
            // The head may have moved again since the rejected plan or apply.
            spawn(async move {
                let result = selection.head(&client).await;
                pending.set(false);
                match result {
                    Ok(head) => on_open_revision.call(head.revision),
                    Err(err) => report.call(err),
                }
            });
        }
    };
    let plan = {
        let selection = selection.clone();
        let metadata = metadata.clone();
        move |_| {
            if !writable
                || newer.peek().is_some()
                || !session.connected()
                || *pending.peek()
                || review.peek().is_some()
            {
                return;
            }
            let input = input(&selection, &metadata, &layers.peek());
            pending.set(true);
            failure.set(None);
            let client = (session.client)();
            spawn(async move {
                match Review::plan(&client, input).await {
                    Ok(item) => review.set(Some(Rc::new(item))),
                    Err(err) => report.call(err),
                }
                pending.set(false);
            });
        }
    };
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let destination = selection.clone();
    let apply = move |_| {
        if !writable || newer.peek().is_some() || !session.connected() || *pending.peek() {
            return;
        }
        let Some(item) = review() else {
            return;
        };
        pending.set(true);
        failure.set(None);
        let client = (session.client)();
        let mut destination = destination.clone();
        spawn(async move {
            let result = item.save(client).await;
            pending.set(false);
            match result {
                Ok(revision) => {
                    if let Some(feedback) = feedback {
                        destination.revision.clone_from(&revision);
                        feedback.saved(
                            "Saved a new map version.",
                            destination.route(session.network, None),
                        );
                    }
                    review.set(None);
                    announcement.set("Saved a new map version.".into());
                    on_open_revision.call(revision);
                }
                Err(err) => report.call(err),
            }
        });
    };
    rsx! {
        section { class: "ui-stack", aria_labelledby: "map-marker-heading",
            h4 { id: "map-marker-heading", "Markers, spawns and regions" }
            p { role: "status", class: if announcement.read().is_empty() { "ui-sr-only" } else { "ui-pane-meta" },
                "{announcement}" }
            if !writable {
                p { class: "ui-pane-meta", "Read only. Editing requires write access to the current branch revision." }
            }
            if let Some(current) = newer() {
                RevisionConflict { selection: selection.clone(), current, connected, pending: pending(), on_reload: reload }
            }
            if let Some(initial) = editing().filter(|_| writable) {
                Editor {
                    initial, source: source.clone(), dimension:dimension.clone(), picked, layers,
                    on_stage: move |_| preview.call("Edit staged."),
                    on_cancel: move |_| editing.set(None),
                }
            } else if writable {
                div { class: "ui-row",
                    for kind in KINDS {
                        Button { key: "{kind.label()}", label: "Add {kind.label()}", disabled: locked, size: ControlSize::Small, icon: Glyph::Plus,
                            on_press: {
                                let dimension = dimension.clone();
                                move |_| editing.set(Some(Draft::new(kind, dimension.clone(), picked)))
                            },
                        }
                    }
                }
            }
            if dirty {
                DraftExport { selection: selection.clone(), metadata: metadata.clone(), layers }
                if !connected { p { role: "status", "Reconnect to review or reload this draft." } }
                if writable && editing.read().is_none() && newer.read().is_none() {
                    div { class: "ui-row",
                        Button { label: "Review changes", variant: ButtonVariant::Primary, disabled: !connected,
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
            EntryList { layers, selected:picked.map(|block|(dimension.clone(),block)),
                writable: writable && !locked && editing.read().is_none(), on_locate,
                on_edit: move |item| editing.set(Some(item)),
                on_delete: move |(kind, id): (Kind, String)| {
                    if let Some(target) = reference(&metadata, &layers.read(), kind, &id) {
                        failure.set(Some(ApiError::new(ErrorCode::InvalidInput,
                            format!("Cannot delete {id}. Remove the reference from {target} first."))));
                        return;
                    }
                    layers.write().remove(kind, &id);
                    preview.call("Deletion staged.");
                },
            }
            if let Some(item) = review().filter(|_| writable) {
                if let Some(err) = failure() {
                    crate::console::RetryReview { message: diagnostic(&err),
                        on_review: move |_| failure.set(None), on_cancel: move |_| review.set(None) }
                } else {
                    crate::confirm::Confirm {
                        plan: item.plan.clone(), action: "Save revision", connected,
                        scope: super::map_scope(session, &selection.branch),
                        sentences: vec!["Save a new version and keep the previous one.".to_owned(),
                            changes(&source.layers, &layers.read()).join(". ")],
                        pending: pending().then(|| "Saving revision".to_owned()),
                        on_confirm: apply, on_cancel: move |_| review.set(None),
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
