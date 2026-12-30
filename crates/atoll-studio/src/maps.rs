//! Scope-bound library and immutable revision pages. Camera links only identify
//! a view. Every read and mutation still goes through the authorized session.

#[cfg(target_arch = "wasm32")]
mod browser;
mod camera;
pub(super) use camera::focus;
mod comparison;
mod create;
mod discussion;
mod gallery;
mod markers;
mod pick;
mod render;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
mod versions;
mod viewport;

pub(super) use camera::reduced_motion;
pub(super) use pick::PickBlock;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_client::Client;
use atoll_mapview::stream::Source;
use atoll_types::{ApiError, ErrorCode, NetworkId};
use atoll_ui::{
    Alert, AlertTone, Banner, Button, EmptyKind, EmptyState, Glyph, Icon, Spinner, Tag, TagTone,
    TextField, Toggle, format_number, format_quantity,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Route, control,
    integrations::settings::kept::{RefreshNotice, use_kept},
    map_picture::{MapPicture, Picture},
    workspace::Session,
};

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
    if !allowed(session, "map.list") {
        return rsx! { EmptyState { title: "Maps are unavailable", kind: EmptyKind::MissingAccess,
        guidance: "Ask an administrator for access to maps." } };
    }
    rsx! { gallery::Gallery {} }
}

fn map_scope(session: Session, target: &str) -> atoll_ui::Scope {
    let mut scope = session.scope();
    scope.target = target.into();
    scope
}

impl Picture {
    fn message(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::Working => "The picture is being made",
            Self::Large(_) => "This map has more than 1,024 chunks.",
            Self::Failed(_) => "The picture couldn’t be made.",
            Self::Manual(_) => "No picture for this version.",
            #[cfg(target_arch = "wasm32")]
            Self::Unavailable => "Couldn’t load the picture.",
        }
    }
}

#[component]
fn Thumbnail(
    map: String,
    revision: String,
    isometric: bool,
    state: Option<Signal<Picture>>,
    #[props(default)] generation: u64,
) -> Element {
    let own = use_signal(|| Picture::Working);
    let loaded = state.unwrap_or(own);
    rsx! {
        div { class:"map-thumb",
            MapPicture {map,revision,overhead:!isometric,state:loaded,generation,explain:true,
                fallback:rsx! {
                    span { class:if loaded()==Picture::Working {"ui-row ui-caption ui-loading"} else {"ui-row ui-caption"},
                        role:"status", Icon { glyph:Glyph::Map,size:24 } {loaded().message()} }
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
    atlas: Option<String>,
    refresh: Option<String>,
    #[serde(default)]
    can_render: bool,
    tiles: Vec<Source>,
    diagnostics: Vec<Diagnostic>,
}

impl Report {
    fn matches(&self, selection: &Selection) -> bool {
        self.revision == selection.revision
            && digest(&self.revision)
            && selection.map.parse::<Segment>().is_ok()
            && digest(&self.report)
            && self.atlas.as_deref().is_none_or(digest)
            && self.tiles.iter().all(Source::valid)
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    fn atlas_request(&self, selection: &Selection) -> Option<(String, &str)> {
        let expected = self.atlas.as_deref()?;
        // The digest checks the bytes. Only the map, revision and report
        // identify the authorized route, never an address in the blob store.
        let url = format!(
            "/v1/maps/{}/{}/atlas/{}",
            selection.map, selection.revision, self.report
        );
        Some((url, expected))
    }
}

#[derive(PartialEq)]
struct Page {
    record: Record,
    metadata: Option<Rc<Value>>,
    report: Option<Rc<Report>>,
    picture: Picture,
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
        picture: Picture::Manual(false),
    }
    .with_preview(client, selection)
    .await
}

impl Page {
    fn private(&self) -> bool {
        self.report
            .as_ref()
            .is_some_and(|report| report.atlas.is_some())
    }

    // Drop the private canvas if discovery withdraws access while it is open.
    fn can_show_textures(&self, session: Session) -> bool {
        self.report
            .as_ref()
            .is_none_or(|report| report.atlas.is_none() || allowed(session, "tiles.atlas"))
    }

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
        let (report, picture) = match status {
            Ok(result) => {
                let data = result.output;
                // The renderer version only names its cached tiles. Each
                // tile states its own format, which the decoder checks.
                if !data.matches(selection) {
                    return Err(ApiError::new(
                        ErrorCode::InvalidInput,
                        "Unsupported or mismatched map preview.",
                    ));
                }
                let picture = Picture::refresh(data.refresh.as_deref(), data.can_render);
                (Some(Rc::new(data)), picture)
            }
            Err(e)
                if e.code == ErrorCode::NotFound
                    && (self.metadata.is_some() || e.details["preview"].is_string()) =>
            {
                (None, Picture::missing(&e))
            }
            Err(e) => return Err(e),
        };
        Ok(Rc::new(Page {
            record: self.record.clone(),
            metadata: self.metadata.clone(),
            report,
            picture,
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
            crate::live::wait_until_visible().await;
            crate::map_picture::watch(
                session,
                &target.map,
                &target.revision,
                false,
                read_page(&(session.client)(), &target),
                |page| page.private(),
            )
            .await
            .map_err(|e| failure(session, e))
        }
    });
    let mut refreshing = use_signal(|| false);
    let mut missed = use_signal(|| None::<atoll_types::Timestamp>);
    let mut versions = use_signal(|| false);
    let show_versions = use_callback(move |()| versions.set(true));
    let refresh = use_callback({
        let selection = selection.clone();
        move |()| {
            if *refreshing.peek() {
                return;
            }
            let Some(Ok(data)) = page.peek().clone() else {
                return;
            };
            refreshing.set(true);
            let client = (session.client)();
            let selection = selection.clone();
            spawn(async move {
                crate::live::wait_until_visible().await;
                match crate::map_picture::watch(
                    session,
                    &selection.map,
                    &selection.revision,
                    data.private(),
                    data.with_preview(&client, &selection),
                    |page| page.private(),
                )
                .await
                {
                    Ok(updated) => {
                        missed.set(None);
                        if updated != data {
                            page.set(Some(Ok(updated)));
                        }
                    }
                    Err(err)
                        if matches!(
                            err.code,
                            ErrorCode::Forbidden | ErrorCode::Unauthorized | ErrorCode::NotFound
                        ) =>
                    {
                        page.set(Some(Err(failure(session, err))));
                    }
                    Err(_) => {
                        missed
                            .write()
                            .get_or_insert_with(atoll_types::Timestamp::now);
                    }
                }
                refreshing.set(false);
            });
        }
    });
    crate::map_picture::use_recheck(move || refresh.call(()));
    crate::actions::use_actions(if matches!(&*page.read(), Some(Ok(_))) {
        vec![
            crate::actions::Action::callback(
                "Versions and playtest",
                "map branches category size edits",
                Glyph::Map,
                show_versions,
            ),
            crate::actions::Action::callback(
                "Refresh preview",
                "map picture",
                Glyph::Retry,
                refresh,
            ),
        ]
    } else {
        Vec::new()
    });
    if !allowed(session, "map.metadata") || !allowed(session, "tiles.status") {
        return rsx! { Alert { title:"This revision is unavailable.", tone: AlertTone::Danger,
        body:"Ask an administrator for access to maps." } };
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
    if !page_data.can_show_textures(session) {
        return rsx! { Alert { title:"This preview is unavailable.", tone:AlertTone::Danger,
        body:"Ask an administrator for access to map pictures." } };
    }
    let editable = current && !page_data.record.archived;
    rsx! {
        section { class:"ui-stack map-page", aria_label:"Map revision",
            atoll_ui::page::PageHead { title:page_data.record.name.clone(),
                back:atoll_ui::page::BackLink { label:"Maps".into(), href:Route::maps(session.network).to_string() },
                summary:(page_data.record.branches.len()>1 || page_data.record.archived).then(||rsx! {
                    if page_data.record.branches.len()>1 { "{selection.branch}" }
                    if page_data.record.archived { " Archived" }
                }),
                actions:rsx! {
                    Button { id:"map-open-versions", label:"Versions and playtest",
                        icon:Glyph::More, icon_only:true, expanded:versions(), controls:"map-versions",
                        on_press:move |_|versions.toggle() }
                }
            }
            if !current {
                Banner { title:"The branch has moved.", body:"This historical preview is read only. Current markers are hidden." }
            }
            section { id:"map-versions", hidden:!versions(), class:"ui-stack",
                if versions() {
                    h2 { "Versions and playtest" }
                    gallery::Facts { selection:selection.clone(), page:page_data.clone() }
                }
                if versions() && allowed(session,"map.release.list") {
                    versions::Versions { selection:selection.clone(), record:page_data.record.clone(), editable }
                }
                if page_data.report.is_some() {
                    render::Status { selection:selection.clone(), report:page_data.report.clone(),
                        picture:page_data.picture, writable:page_data.report.as_ref().is_some_and(|report|report.can_render) && allowed(session,"map.render"),
                        on_refresh:refresh }
                }
            }
            if missed().is_some() {
                RefreshNotice { since:missed }
                Button { label:"Try again", on_press:refresh, disabled:refreshing() }
            }
            viewport::Viewer { selection, link, page:page_data.clone(),
                writable:editable && allowed(session, markers::OPERATION), on_refresh:refresh }
        }
    }
}
