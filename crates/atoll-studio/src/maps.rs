//! Scope-bound library and immutable revision pages. Camera links only identify
//! a view. Every read and mutation still goes through the authorized session.

#[cfg(target_arch = "wasm32")]
mod browser;
mod camera;
pub(super) use camera::focus;
mod comparison;
mod discussion;
mod markers;
mod render;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod viewport;

pub(super) use camera::reduced_motion;

use std::{collections::BTreeMap, rc::Rc};

use atoll_client::Client;
use atoll_mapview::stream::Source;
use atoll_types::{ApiError, ErrorCode, NetworkId};
use atoll_ui::{
    Alert, AlertTone, Banner, Button, Card, EmptyKind, EmptyState, Glyph, Icon, Reveal, Spinner,
    Tag, TagTone, TextField, TextKind, Toggle, format_number, format_quantity,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Route, control, workspace::Session};

// Map IDs, branch names and revision hashes all use this safe URL alphabet.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Segment(String);

impl std::str::FromStr for Segment {
    type Err = &'static str;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if (1..=64).contains(&raw.len())
            && raw
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            Ok(Self(raw.into()))
        } else {
            Err("Invalid map location")
        }
    }
}

impl std::fmt::Display for Segment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl Route {
    pub(super) fn maps(id: Option<NetworkId>) -> Self {
        Self::Maps {
            network: id.map(|id| id.to_string()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Record {
    id: String,
    name: String,
    category: Option<String>,
    archived: bool,
    branches: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Selection {
    map: String,
    branch: String,
    revision: String,
}

impl Selection {
    fn route(&self, network: Option<NetworkId>, camera: Option<String>) -> Route {
        Route::MapViewer {
            map: Segment(self.map.clone()),
            branch: Segment(self.branch.clone()),
            revision: Segment(self.revision.clone()),
            camera,
            network: network.map(|id| id.to_string()),
        }
    }

    fn input(&self) -> Value {
        json!({"map":self.map, "branch":self.branch, "revision":self.revision})
    }

    async fn head(&self, client: &Client) -> Result<Metadata, ApiError> {
        Ok(client
            .read(
                "map.metadata",
                &json!({"map":self.map, "branch":self.branch}),
            )
            .await?
            .output)
    }
}

fn allowed(session: Session, operation: &str) -> bool {
    session.catalog.read().iter().any(|op| op.name == operation)
}

async fn records(client: &Client, archived: bool) -> Result<Vec<Record>, ApiError> {
    let mut records: Vec<Record> =
        control::list(client, "map.list", json!({"include_archived":archived})).await?;
    records.sort_by(|a, b| (&a.category, &a.name, &a.id).cmp(&(&b.category, &b.name, &b.id)));
    Ok(records)
}

fn failure(session: Session, error: ApiError) -> String {
    if error.code == ErrorCode::Unauthorized {
        session.expired.call(());
    }
    error.message
}

#[component]
pub(super) fn Maps(network: Option<String>) -> Element {
    let session = use_context::<Session>();
    let mut search = use_signal(String::new);
    let mut archived = use_signal(|| false);
    let mut limit = use_signal(|| 8usize);
    let mut isometric = use_signal(|| false);
    let mut refresh = use_signal(|| 0u64);
    let mut library = use_resource(move || async move {
        records(&(session.client)(), archived())
            .await
            .map_err(|e| failure(session, e))
    });
    if !allowed(session, "map.list") {
        return rsx! { Alert { title: "Maps are unavailable.", tone: AlertTone::Danger,
        body: "This scope requires maps.read." } };
    }
    let query = search().trim().to_lowercase();
    let result = library.read();
    let items = match result.as_ref() {
        Some(Ok(items)) => items,
        Some(Err(message)) => {
            return rsx! {
                EmptyState { title:"Cannot open maps", guidance:message.clone(), kind:EmptyKind::Unavailable,
                    action:rsx! { Button { label:"Retry", on_press:move |_| library.restart() } }
                }
            };
        }
        None => return rsx! { Spinner { label: "Loading maps…" } },
    };
    let matches: Vec<_> = items
        .iter()
        .filter(|item| {
            item.name.to_lowercase().contains(&query)
                || item
                    .category
                    .as_deref()
                    .is_some_and(|group| group.to_lowercase().contains(&query))
        })
        .collect();
    let count = matches.len();
    rsx! {
        section { class:"ui-stack map-library", aria_label:"Map library",
            div { class:"ui-row",
                TextField { id:"map-search", label:"Search maps", placeholder:"Name or category",
                    kind:TextKind::Search, value:search(), clearable:true, icon:Glyph::Search,
                    on_edit:move |q| { search.set(q); limit.set(8); } }
                Toggle { label:"Isometric previews", pressed:isometric(), on_toggle:move |value| isometric.set(value) }
                Toggle { label:"Include archived", pressed:archived(), on_toggle:move |value| archived.set(value) }
                Button { label:"Refresh maps", icon:Glyph::Retry, on_press:move |_| {
                    // A second render can replace the thumbnail of the same head.
                    refresh += 1;
                    library.restart();
                } }
            }
            if allowed(session, "map.import") && allowed(session, "upload.begin") {
                details { class:"ui-band ui-disclosure", open:items.is_empty(),
                    summary { "Import world" }
                    crate::library::WorldImport { on_imported: move |_| library.restart() }
                }
            }
            p { class:"ui-caption", role:"status", {format_quantity(count, "map", "maps")} }
            if items.is_empty() {
                EmptyState { kind:EmptyKind::FirstUse, illustration:true, title:"No maps yet",
                    guidance:"Import a world ZIP above or create a map to start building.",
                    action:rsx! {
                        if allowed(session, "map.import") {
                            Button { label:"Import map", variant:atoll_ui::ButtonVariant::Primary, icon:Glyph::Plus,
                                shell_link:true, href:Route::operations(session.network, "map.import".into()).to_string() }
                        }
                    }
                }
            } else if count == 0 {
                EmptyState { kind:EmptyKind::NoMatches, title:"No maps match your search.",
                    guidance:"Try a different name or category." }
            }
            Reveal { class:"map-grid", stagger_ms:24,
                for item in matches.into_iter().take(limit()) {
                    Card { key:"{item.id}", title:item.name.clone(),
                        media:item.branches.get("main").map(|head| rsx! {
                            Thumbnail { key:"{head}/{refresh}/{isometric}", isometric:isometric(), map:item.id.clone(), revision:head.clone() }
                        }),
                        tag:rsx! {
                            div { class:"ui-row",
                                Tag { label:item.category.as_deref().unwrap_or("Uncategorized"), tone:TagTone::Blue }
                                if item.archived { Tag { label:"Archived", tone:TagTone::Amber } }
                            }
                        },
                        div { class:"map-branches",
                            for (branch, revision) in &item.branches {
                                Link { key:"{branch}", to:Selection { map:item.id.clone(), branch:branch.clone(), revision:revision.clone() }.route(session.network, None),
                                    span { "Open {branch} · " code { "{short(revision)}" } }
                                    span { class:"ui-sr-only", " in {item.name}" }
                                    Icon { glyph:Glyph::ArrowRight }
                                }
                            }
                        }
                    }
                }
            }
            if count > limit() {
                Button { label:"Show more maps", on_press:move |_| limit += 8 }
            }
        }
    }
}

fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

#[component]
fn Thumbnail(map: String, revision: String, isometric: bool) -> Element {
    let id = format!("map-thumb-{map}");
    let loaded = use_signal(|| None::<bool>);
    #[cfg(target_arch = "wasm32")]
    let session = use_context::<Session>();
    rsx! {
        div { class:"map-thumb",
            canvas { class:"ui-pixelated", width:"256", height:"256", id, aria_hidden:"true", hidden:loaded()!=Some(true),
                onmounted:move |_| {
                    #[cfg(target_arch = "wasm32")]
                    {
                        let mut loaded = loaded;
                        let (map, revision) = (map.clone(), revision.clone());
                        spawn(async move { loaded.set(Some(browser::thumbnail(&map, &revision, isometric, session).await.is_ok())); });
                    }
                }
            }
            if loaded() != Some(true) {
                span { class:"ui-row ui-caption", Icon { glyph:Glyph::Map, size:24 }
                    if loaded()==Some(false) { "No preview" } else if isometric { "Isometric preview" } else { "Overhead preview" }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct Metadata {
    revision: String,
    metadata: Value,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Diagnostic {
    message: String,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Report {
    revision: String,
    report: String,
    renderer: u32,
    tiles: Vec<Source>,
    diagnostics: Vec<Diagnostic>,
}

#[derive(PartialEq)]
struct Page {
    record: Record,
    metadata: Option<Rc<Value>>,
    report: Option<Rc<Report>>,
}

async fn read_page(client: &Client, selection: &Selection) -> Result<Rc<Page>, ApiError> {
    let record = records(client, true)
        .await?
        .into_iter()
        .find(|r| r.id == selection.map)
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotFound,
                "This map is unavailable in the selected network.",
            )
        })?;
    let head = selection.head(client).await?;
    // A branch may move while a reviewer has a camera link. Never overlay
    // today's spawns on a historical mesh or allow a stale write.
    let metadata = (head.revision == selection.revision).then(|| Rc::new(head.metadata));
    Page {
        record,
        metadata,
        report: None,
    }
    .with_preview(client, selection)
    .await
}

impl Page {
    // Render completion can race an edit on another client. Refresh only
    // the pinned preview, keeping the editor and its original base alive.
    async fn with_preview(
        &self,
        client: &Client,
        selection: &Selection,
    ) -> Result<Rc<Self>, ApiError> {
        let status = client
            .read::<Report>(
                "tiles.status",
                &json!({"map":selection.map, "revision":selection.revision}),
            )
            .await;
        let report = match status {
            Ok(result) => {
                let data = result.output;
                if data.renderer != 1
                    || data.revision != selection.revision
                    || !digest(&data.report)
                    || data.tiles.iter().any(|tile| !tile.valid())
                {
                    return Err(ApiError::new(
                        ErrorCode::InvalidInput,
                        "Unsupported or mismatched map preview.",
                    ));
                }
                Some(Rc::new(data))
            }
            Err(e) if e.code == ErrorCode::NotFound && self.metadata.is_some() => None,
            Err(e) => return Err(e),
        };
        Ok(Rc::new(Page {
            record: self.record.clone(),
            metadata: self.metadata.clone(),
            report,
        }))
    }
}

fn digest(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[component]
pub(super) fn MapViewer(
    map: Segment,
    branch: Segment,
    revision: Segment,
    network: Option<String>,
    camera: Option<String>,
) -> Element {
    let selection = Selection {
        map: map.0,
        branch: branch.0,
        revision: revision.0,
    };
    let key = format!(
        "{}/{}/{}/{}",
        selection.map,
        selection.branch,
        selection.revision,
        camera.as_deref().unwrap_or_default()
    );
    rsx! { for selection in [selection] {
        Revision { key:"{key}", selection, link:camera.clone() }
    } }
}

#[component]
fn Revision(selection: Selection, link: Option<String>) -> Element {
    let session = use_context::<Session>();
    let target = selection.clone();
    let mut page = use_resource(move || {
        let target = target.clone();
        async move {
            read_page(&(session.client)(), &target)
                .await
                .map_err(|e| failure(session, e))
        }
    });
    let mut refreshing = use_signal(|| false);
    let mut refresh_error = use_signal(|| None::<String>);
    if !allowed(session, "map.metadata") || !allowed(session, "tiles.status") {
        return rsx! { Alert { title:"This revision is unavailable.", tone: AlertTone::Danger,
        body:"This scope requires maps.read." } };
    }
    let data = page.read();
    let page_data = match data.as_ref() {
        Some(Ok(page)) => page.clone(),
        Some(Err(message)) => {
            return rsx! {
                Link { to: Route::maps(session.network), "All maps" }
                EmptyState { kind:EmptyKind::Unavailable, title:"Cannot open this revision", guidance:message.clone(),
                    action:rsx! { Button { label:"Retry", on_press:move |_| page.restart() } } }
            };
        }
        None => return rsx! { Spinner { label:"Opening map revision…" } },
    };
    let current = page_data.metadata.is_some();
    let editable = current && !page_data.record.archived;
    let refresh = {
        let selection = selection.clone();
        let data = page_data.clone();
        move |_| {
            if *refreshing.peek() {
                return;
            }
            refreshing.set(true);
            refresh_error.set(None);
            let client = (session.client)();
            let selection = selection.clone();
            let data = data.clone();
            spawn(async move {
                match data.with_preview(&client, &selection).await {
                    Ok(updated) => page.set(Some(Ok(updated))),
                    Err(err) => refresh_error.set(Some(failure(session, err))),
                }
                refreshing.set(false);
            });
        }
    };
    rsx! {
        section { class:"ui-stack map-page", aria_label:"Map revision",
            div { class:"ui-row map-title",
                Link { to:Route::maps(session.network), Icon { glyph:Glyph::ArrowLeft } "All maps" }
                h2 { "{page_data.record.name}" }
                code { "{selection.branch}" }
                if page_data.record.archived { Tag { label:"Archived", tone:TagTone::Amber } }
                details { class:"ui-disclosure",
                    summary { "Revision {short(&selection.revision)}" }
                    code { "{selection.revision}" }
                }
            }
            if !current {
                Banner { title:"The branch has moved.", body:"This historical preview is read only. Current markers are hidden." }
            }
            render::Status { selection:selection.clone(), report:page_data.report.clone(),
                writable:editable && allowed(session,"map.render"), on_refresh:refresh }
            if refreshing() { Spinner { label:"Refreshing preview…" } }
            if let Some(message) = refresh_error() {
                Alert { title:"Preview refresh failed.", tone:AlertTone::Danger, body:message }
            }
            viewport::Viewer { selection, link, page:page_data, writable:editable && allowed(session, markers::OPERATION) }
        }
    }
}
