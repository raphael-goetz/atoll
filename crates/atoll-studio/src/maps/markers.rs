//! Revision-local marker drafts. No canvas or GPU is needed to edit the list.

mod editor;
mod model;
mod overlay;
mod places;

use std::{collections::BTreeSet, rc::Rc};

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
const KINDS: [Kind; 4] = [Kind::Marker, Kind::Spawn, Kind::Region, Kind::Objective];

fn tone(kind: Kind) -> TagTone {
    match kind {
        Kind::Marker | Kind::Objective => TagTone::Blue,
        Kind::Spawn => TagTone::Green,
        Kind::Region => TagTone::Amber,
    }
}

fn coordinate(p: &Position) -> String {
    let [x, y, z] = p.xyz;
    format!("{x}, {y}, {z}")
}

/// One line of the list, with the rest behind it.
#[derive(Clone, PartialEq)]
struct Entry {
    kind: Kind,
    id: String,
    name: String,
    place: String,
    summary: String,
    editable: bool,
}

impl Entry {
    fn found(&self, text: &str) -> bool {
        [&self.name, &self.id, &self.summary]
            .iter()
            .any(|field| field.to_lowercase().contains(text))
    }

    /// The name without the number a builder counts with: "candle 12" is one
    /// of the candles.
    fn family(&self) -> (&str, u64) {
        family(&self.name)
    }
}

fn family(name: &str) -> (&str, u64) {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = name[stem.len()..].parse().unwrap_or(0);
    let short = stem.trim_end_matches([' ', '_', '-', '#', '.']);
    if short.is_empty() {
        (name, 0)
    } else {
        (short, number)
    }
}

fn marker_name<'a>(id: &'a str, marker: &'a model::Marker) -> &'a str {
    if marker.label.trim().is_empty() {
        id
    } else {
        &marker.label
    }
}

type Place = (String, [i32; 3]);

/// The markers worth a circle: those of the open group, the chosen one, those
/// at the chosen block and those that are not saved yet.
fn visible(
    layers: &Layers,
    saved: Option<&Metadata>,
    group: Option<&str>,
    opened: Option<&(Kind, String)>,
    selected: Option<&Place>,
) -> BTreeSet<String> {
    let chosen = |id: &str, marker: &model::Marker| {
        group == Some(family(marker_name(id, marker)).0)
            || opened.is_some_and(|(kind, open)| *kind == Kind::Marker && open == id)
            || selected.is_some_and(|(dim, block)| layers.at_block(Kind::Marker, id, dim, *block))
            || saved.is_some_and(|saved| saved.layers.markers.get(id) != Some(marker))
    };
    layers
        .markers
        .iter()
        .filter(|(id, marker)| chosen(id, marker))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Entries of one kind that share a name stand together, in counting order.
fn families(items: Vec<Entry>) -> Vec<(String, Vec<Entry>)> {
    let mut groups: Vec<(String, Vec<Entry>)> = Vec::new();
    for item in items {
        let stem = item.family().0.to_owned();
        match groups
            .iter_mut()
            .find(|(name, group)| *name == stem && group[0].kind == item.kind)
        {
            Some((_, group)) => group.push(item),
            None => groups.push((stem, vec![item])),
        }
    }
    for (_, group) in &mut groups {
        group.sort_by_key(|item| item.family().1);
    }
    groups
}

fn entries(layers: &Layers) -> Vec<Entry> {
    let mut list = Vec::new();
    for (id, marker) in &layers.markers {
        let visibility = if marker.public {
            "Visible to players"
        } else {
            "Private"
        };
        list.push(Entry {
            kind: Kind::Marker,
            id: id.clone(),
            name: marker_name(id, marker).to_owned(),
            place: coordinate(&marker.position),
            summary: format!("{visibility} · {}", marker.position.dimension),
            editable: true,
        });
    }
    for (id, spawn) in &layers.spawns {
        let team = spawn.team.as_deref().unwrap_or("No team");
        list.push(Entry {
            kind: Kind::Spawn,
            id: id.clone(),
            name: id.clone(),
            place: coordinate(&spawn.position),
            summary: format!(
                "{} · {team} · {} · Yaw {}° · Pitch {}°",
                spawn.purpose, spawn.position.dimension, spawn.yaw, spawn.pitch
            ),
            editable: true,
        });
    }
    for (id, objective) in &layers.objectives {
        list.push(Entry {
            kind: Kind::Objective,
            id: id.clone(),
            name: id.clone(),
            place: coordinate(&objective.position),
            summary: format!("{} · {}", objective.kind, objective.position.dimension),
            editable: true,
        });
    }
    for (id, region) in &layers.regions {
        let (place, shape, editable) = match &region.shape {
            Shape::Cuboid { bounds } => {
                let [x, y, z] = bounds.min;
                (
                    format!("{x}, {y}, {z}"),
                    format!("{:?} to {:?}", bounds.min, bounds.max),
                    true,
                )
            }
            Shape::Polygon {
                vertices,
                min_y,
                max_y,
            } => (
                "Polygon".to_owned(),
                format!(
                    "Polygon · {} corners · Y {min_y} to {max_y} · Read only",
                    vertices.len()
                ),
                false,
            ),
        };
        list.push(Entry {
            kind: Kind::Region,
            id: id.clone(),
            name: id.clone(),
            place,
            summary: format!(
                "{} · {shape} · Priority {}",
                region.dimension, region.priority
            ),
            editable,
        });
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
    /// The saved document, to tell which markers are new.
    saved: Option<Rc<Metadata>>,
    on_show: Option<EventHandler<BTreeSet<String>>>,
) -> Element {
    let mut opened = use_signal(|| None::<(Kind, String)>);
    let mut unfolded = use_signal(|| None::<(Kind, String)>);
    let mut search = use_signal(String::new);
    let shown = use_memo(use_reactive(
        (&selected, &saved),
        move |(selected, saved)| {
            let unfolded = unfolded.read();
            let group = unfolded
                .as_ref()
                .filter(|(kind, _)| *kind == Kind::Marker && search.read().trim().is_empty());
            visible(
                &layers.read(),
                saved.as_deref(),
                group.map(|(_, name)| name.as_str()),
                opened.read().as_ref(),
                selected.as_ref(),
            )
        },
    ));
    use_effect(move || {
        if let Some(show) = on_show {
            show.call(shown());
        }
    });
    let data = layers.read();
    let all = entries(&data);
    let total = all.len();
    let text = search.read().trim().to_lowercase();
    let (hits, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|item| {
        selected
            .as_ref()
            .is_some_and(|(dimension, block)| data.at_block(item.kind, &item.id, dimension, *block))
    });
    let rest = rest
        .into_iter()
        .filter(|item| item.found(&text))
        .collect::<Vec<_>>();
    let nothing = hits.is_empty() && rest.is_empty();
    // Somebody who searches wants the places, not the groups.
    let groups = if text.is_empty() {
        families(rest)
    } else {
        rest.into_iter()
            .map(|item| (item.name.clone(), vec![item]))
            .collect()
    };
    let row = |item: Entry, hit: bool| {
        let key = (item.kind, item.id.clone());
        let open = hit || *opened.read() == Some(key.clone());
        rsx! {
            EntryRow { key: "{item.kind.label()}-{item.id}", item, hit, open, writable,
                on_open: move |()| {
                    if *opened.peek() == Some(key.clone()) {
                        opened.set(None);
                        return;
                    }
                    opened.set(Some(key.clone()));
                    if let Some(locate) = on_locate
                        && let Some(location) = layers.peek().location(key.0, &key.1)
                    {
                        locate.call(location);
                    }
                },
                on_edit: move |(kind, id): (Kind, String)| {
                    if let Some(item) = layers.peek().edit(kind, &id) { on_edit.call(item); }
                },
                on_delete,
            }
        }
    };
    rsx! {
        if total > 8 {
            TextField { id: "map-entry-search", label: "Find a marker, spawn, objective or region", value: search(),
                kind: TextKind::Search, on_edit: move |value| search.set(value) }
        }
        if total == 0 {
            p { class: "ui-pane-meta", "No markers, spawns, objectives or regions in this revision." }
        } else if nothing {
            p { class: "ui-pane-meta", role: "status", "Nothing has this name." }
        } else {
            ul { class: "map-entries", aria_label: "Map markers, spawns and regions",
                for item in hits { {row(item, true)} }
                for (name, mut group) in groups {
                    if group.len() > 1 {
                        li { key: "group-{group[0].kind.label()}-{name}",
                            details { open: unfolded.read().as_ref() == Some(&(group[0].kind, name.clone())),
                                summary { id: "map-entry-group-{group[0].kind.label()}-{name}",
                                    onclick: {
                                        let this = (group[0].kind, name.clone());
                                        move |event: MouseEvent| {
                                            event.prevent_default();
                                            let open = *unfolded.peek() == Some(this.clone());
                                            unfolded.set((!open).then(|| this.clone()));
                                        }
                                    },
                                    "{name}, {atoll_ui::format_number(group.len())}" }
                                ul { class: "map-entries", aria_label: "{name}",
                                    for item in group.iter().cloned() { {row(item, false)} }
                                }
                            }
                        }
                    } else if let Some(item) = group.pop() {
                        {row(item, false)}
                    }
                }
            }
        }
    }
}

#[component]
fn EntryRow(
    item: Entry,
    hit: bool,
    open: bool,
    writable: bool,
    on_open: EventHandler<()>,
    on_edit: EventHandler<(Kind, String)>,
    on_delete: EventHandler<(Kind, String)>,
) -> Element {
    let Entry {
        kind,
        id,
        name,
        place,
        summary,
        editable,
    } = item;
    let label = kind.label();
    let target = (kind, id.clone());
    rsx! {
        li { "data-picked": hit.then_some("true"),
            if hit { strong { "At this block" } }
            button { id: "map-entry-row-{label}-{id}", class: "map-entry", r#type: "button",
                aria_expanded: open.to_string(), onclick: move |_| on_open.call(()),
                span { "{name}" }
                span { class: "ui-caption", "{place}" }
            }
            if open {
                div { class: "ui-stack map-entry-more",
                    div { class: "ui-row",
                        Tag { label, size: TagSize::Small, tone: tone(kind) }
                        if id != name { code { "{id}" } }
                    }
                    p { class: "ui-pane-meta", {summary} }
                    if editable && writable {
                        div { class: "ui-row",
                            Button { label: "Edit {label} {id}", size: ControlSize::Small,
                                on_press: {
                                    let target = target.clone();
                                    move |_| on_edit.call(target.clone())
                                } }
                            Button { label: "Delete {label} {id}", size: ControlSize::Small,
                                icon: Glyph::Trash, icon_only: true, variant: ButtonVariant::Ghost,
                                on_press: move |_| on_delete.call(target.clone()) }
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
fn merged_metadata(original: &Value, layers: &Layers) -> Value {
    let mut metadata = original.clone();
    if let Some(players) = layers.players {
        metadata["players"]["max"] = json!(players.max);
    }
    metadata["markers"] = json!(layers.markers);
    metadata["spawns"] = json!(layers.spawns);
    if original.get("objectives").is_some() || !layers.objectives.is_empty() {
        metadata["objectives"] = json!(layers.objectives);
    }
    metadata["regions"] = json!(layers.regions);
    metadata
}

fn input(selection: &Selection, original: &Value, layers: &Layers) -> Value {
    let mut input = selection.input();
    input["metadata"] = merged_metadata(original, layers);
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
    for (objective, item) in &layers.objectives {
        if kind == Kind::Objective && objective == id {
            continue;
        }
        for (name, field) in item
            .extra
            .get("fields")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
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
    if staged.players != original.players
        && let Some(players) = staged.players
    {
        diff.push(format!("Allow up to {} players", players.max));
    }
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
    mut pending: Signal<bool>,
    selection: Selection,
    on_open_revision: EventHandler<String>,
    on_preview: Option<EventHandler<Value>>,
    on_show: Option<EventHandler<BTreeSet<String>>>,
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
    let mut modified = use_signal(|| false);
    let mut review = use_signal(|| None::<Rc<Review>>);
    let mut newer = use_signal(|| None::<String>);
    let mut failure = use_signal(|| None::<ApiError>);
    let mut announcement = use_signal(String::new);
    let dirty = *layers.read() != source.layers;
    crate::kraken::use_edits(dirty || (editing.read().is_some() && modified()), false);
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
                    on_modified: move |value| modified.set(value),
                    on_stage: move |_| preview.call("Edit staged."),
                    on_cancel: move |_| editing.set(None),
                }
            } else if writable {
                div { class: "ui-row",
                    for kind in [Kind::Marker, Kind::Spawn, Kind::Region] {
                        Button { key: "{kind.label()}", label: "Add {kind.label()}", disabled: locked, size: ControlSize::Small, icon: Glyph::Plus,
                            on_press: {
                                let dimension = dimension.clone();
                                move |_| editing.set(Some(Draft::new(kind, dimension.clone(), picked)))
                            },
                        }
                    }
                }
            }
            if writable && session.catalog.read().iter().any(|op| op.name == "game.template.list") {
                places::Places { dimension:dimension.clone(), picked, original:metadata.clone(), layers, hidden:editing.read().is_some() || locked,
                    on_add:move |draft| editing.set(Some(draft)),
                    on_limit:move |max| {
                        if let Some(range) = &mut layers.write().players {range.max=max;}
                        preview.call("Player limit staged.");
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
                saved: source.clone(), on_show,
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
