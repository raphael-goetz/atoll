//! Uploads to the host and the network's asset library. Files leave the
//! browser in bounded parts through the upload route; "Uploaded" appears only
//! once the host has registered the asset or staged the world.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::{rc::Rc, time::Duration};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, Checkbox, Choice, ChosenFile, ComboBox, FileDropzone, FileEntry,
    FileStatus, Glyph, ReadState, SearchField, Select, TextField,
    page::{CopyField, Details, Trouble},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::workspace::Session;

/// Bytes per part sent to the upload route, well under its 4 MiB limit.
pub(crate) const PART_BYTES: u64 = 1024 * 1024;

/// Largest asset file the host accepts.
pub(crate) const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;

/// Largest world ZIP the host accepts.
pub(crate) const MAX_WORLD_BYTES: u64 = 1 << 30;

/// Label of the control that overwrites an existing library asset.
const REPLACE_LABEL: &str = "Replace an existing file at this path";
/// What replacing does to content that is already published.
const REPLACE_HINT: &str =
    "Content that already uses the old file keeps it until you choose the file again.";

/// Where the bytes of an upload come from.
#[derive(Clone)]
pub(crate) enum Source {
    /// Bytes already in memory, such as a checked `.bbmodel`.
    Bytes(Rc<Vec<u8>>),
    /// A browser file, read one part at a time.
    #[cfg(target_arch = "wasm32")]
    File(web_sys::File),
}

impl Source {
    pub(crate) fn chosen(file: &ChosenFile) -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            Self::File(file.file.clone())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = file;
            Self::Bytes(Rc::new(Vec::new()))
        }
    }

    async fn slice(&self, start: u64, end: u64) -> Result<Vec<u8>, ApiError> {
        match self {
            Self::Bytes(bytes) => Ok(bytes
                .get(start as usize..end as usize)
                .ok_or_else(|| browser("The file changed while it was being uploaded."))?
                .to_vec()),
            #[cfg(target_arch = "wasm32")]
            Self::File(file) => {
                let blob = file
                    .slice_with_f64_and_f64(start as f64, end as f64)
                    .map_err(|_| browser("The browser could not read this file."))?;
                let buffer = wasm_bindgen_futures::JsFuture::from(blob.array_buffer())
                    .await
                    .map_err(|_| browser("The browser could not read this file."))?;
                Ok(js_sys::Uint8Array::new(&buffer).to_vec())
            }
        }
    }
}

fn browser(message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

/// Plan, confirm and apply one change as the signed-in staff member.
pub(crate) async fn change(client: &Client, name: &str, input: Value) -> Result<Value, ApiError> {
    let plan = client.plan(name, &input).await?;
    Ok(client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await?
        .output)
}

/// Send a file in parts and finish the upload. Reports whole percentages.
/// Returns the host's receipt. An unfinished upload is aborted.
pub(crate) async fn send(
    client: &Client,
    kind: &str,
    name: &str,
    size: u64,
    source: &Source,
    mut progress: impl FnMut(u8),
) -> Result<Value, ApiError> {
    if size == 0 {
        return Err(browser("The file is empty."));
    }
    let begun = change(
        client,
        "upload.begin",
        json!({"kind": kind, "size": size, "name": name}),
    )
    .await?;
    // Slow links and large worlds outlast an ordinary request.
    let sender = client.clone().with_timeout(Duration::from_secs(120));
    let finisher = client.clone().with_timeout(Duration::from_secs(300));
    let handle = begun["upload"].as_str().unwrap_or_default().to_owned();
    let result = async {
        let mut offset = 0;
        while offset < size {
            let end = (offset + PART_BYTES).min(size);
            let part = source.slice(offset, end).await?;
            let state: Value = sender.upload_part(&handle, offset, part).await?;
            offset = state["received"].as_u64().unwrap_or(end);
            progress((offset.saturating_mul(100) / size).min(99) as u8);
        }
        change(&finisher, "upload.finish", json!({"upload": handle})).await
    }
    .await;
    if result.is_err() {
        let _ = change(client, "upload.abort", json!({"upload": handle})).await;
    }
    result
}

/// Progress of one file through upload and registration.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Phase {
    Idle,
    /// Chosen, waiting for the author to start.
    Chosen {
        name: String,
        size: u64,
    },
    Sending {
        name: String,
        size: u64,
        percent: u8,
    },
    /// Bytes are on the host; registration or import is pending.
    Confirming {
        name: String,
        size: u64,
    },
    /// The host answered. Only this state shows "Uploaded".
    Done {
        name: String,
        size: u64,
        result: Value,
    },
    Failed {
        name: String,
        size: u64,
        message: String,
    },
}

impl Phase {
    pub(crate) fn entry(&self) -> Vec<FileEntry> {
        let (name, size, status) = match self {
            Self::Idle => return Vec::new(),
            Self::Chosen { name, size } => (name, *size, FileStatus::Queued),
            Self::Sending {
                name,
                size,
                percent,
            } => (name, *size, FileStatus::Uploading(Some(*percent))),
            Self::Confirming { name, size } => (name, *size, FileStatus::Uploading(Some(99))),
            Self::Done { name, size, .. } => (name, *size, FileStatus::Complete),
            Self::Failed {
                name,
                size,
                message,
            } => (name, *size, FileStatus::Error(message.clone())),
        };
        vec![FileEntry {
            id: "upload".into(),
            name: name.clone(),
            size,
            status,
        }]
    }

    fn busy(&self) -> bool {
        matches!(self, Self::Sending { .. } | Self::Confirming { .. })
    }

    fn file(&self) -> Option<(String, u64)> {
        match self {
            Self::Idle => None,
            Self::Chosen { name, size }
            | Self::Sending { name, size, .. }
            | Self::Confirming { name, size }
            | Self::Done { name, size, .. }
            | Self::Failed { name, size, .. } => Some((name.clone(), *size)),
        }
    }
}

/// Upload, then register in the library. Drives `phase` through every step.
/// With `replace`, an asset already at `path` is overwritten.
pub(crate) async fn upload_asset(
    client: Client,
    mut phase: Signal<Phase>,
    source: Source,
    path: String,
    used_as: String,
    replace: bool,
) -> Result<Value, ApiError> {
    let Some((name, size)) = phase.peek().file() else {
        return Err(browser("Choose a file first."));
    };
    phase.set(Phase::Sending {
        name: name.clone(),
        size,
        percent: 0,
    });
    let outcome = async {
        let receipt = send(&client, "asset", &name, size, &source, |percent| {
            phase.set(Phase::Sending {
                name: name.clone(),
                size,
                percent,
            })
        })
        .await?;
        phase.set(Phase::Confirming {
            name: name.clone(),
            size,
        });
        change(
            &client,
            "asset.register",
            json!({"upload": receipt["upload"], "path": path, "used_as": used_as, "replace": replace}),
        )
        .await
    }
    .await;
    phase.set(match &outcome {
        Ok(entry) => Phase::Done {
            name,
            size: entry["size"].as_u64().unwrap_or(size),
            result: entry.clone(),
        },
        Err(error) => Phase::Failed {
            name,
            size,
            message: error.message.clone(),
        },
    });
    outcome
}

/// The use a file name suggests, as `asset.register` spells it.
pub(crate) fn used_as(name: &str, texture: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".bbmodel") {
        "blockbench"
    } else if lower.ends_with(".json") {
        "model"
    } else if lower.ends_with(".ogg") {
        "sound"
    } else if texture == "item" {
        "item_texture"
    } else if texture == "block" {
        "block_texture"
    } else {
        "texture"
    }
}

/// A library path suggestion: lowercase, safe characters, one folder.
pub(crate) fn suggest_path(namespace: &str, folder: &str, file: &str) -> String {
    let clean: String = file
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{namespace}:{folder}/{clean}")
}

/// Textures the host found inside a project and stored next to it.
#[component]
pub(crate) fn EmbeddedTextures(entry: Value) -> Element {
    let paths: Vec<_> = entry["textures"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["path"].as_str().map(str::to_owned))
        .collect();
    if paths.is_empty() {
        return rsx! {};
    }
    rsx! {
        p { class: "ui-field-help", "These textures were saved with the model." }
        ul { class: "ce-finding-list",
            for (i, path) in paths.into_iter().enumerate() { li { key: "{i}", code { "{path}" } } }
        }
    }
}

/// Parts of a world ZIP the host left out. They do not block the import.
#[component]
pub(crate) fn LeftOut(findings: Value) -> Element {
    let rows: Vec<_> = findings
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let why = match f["code"].as_str()? {
                "skipped_workspace_data" => "private data of an Atoll workspace",
                "skipped_system_file" => "added by an operating system",
                "skipped_empty_region" => {
                    "an empty region file. If something was built there, it is missing in this copy"
                }
                "removed_item_identity" => "custom items here became plain items",
                _ => "not part of the world",
            };
            Some((f["path"].as_str()?.to_owned(), why))
        })
        .collect();
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { role: "status", class: "ce-findings",
            p { "Left out of the import:" }
            ul { class: "ce-finding-list",
                for (i, (path, why)) in rows.into_iter().enumerate() {
                    li { key: "{i}", class: "ce-finding", code { "{path}" } span { "{why}" } }
                }
            }
        }
    }
}

fn file_details(path: &str, hash: &str) -> Element {
    rsx! {
        Details { label: "File details",
            CopyField { label: "Library path", value: path, compact: true }
            CopyField { label: "BLAKE3", value: hash, compact: true }
        }
    }
}

/// Choose a file or store an already checked Blockbench project. Both
/// workflows lock the destination and file together before sending bytes.
#[component]
pub(crate) fn AssetUpload(
    id: String,
    label: String,
    accept: String,
    folder: String,
    #[props(default)] texture: String,
    project: Option<(String, Rc<Vec<u8>>)>,
    on_done: Option<EventHandler<Value>>,
) -> Element {
    let session = use_context::<Session>();
    let checked = project.is_some();
    let mut phase = use_signal(|| match &project {
        Some((name, bytes)) => Phase::Chosen {
            name: name.clone(),
            size: bytes.len() as u64,
        },
        None => Phase::Idle,
    });
    let mut source = use_signal(|| {
        project
            .as_ref()
            .map(|(_, bytes)| Source::Bytes(bytes.clone()))
    });
    let mut path = use_signal(|| {
        project
            .as_ref()
            .map(|(name, _)| suggest_path("custom", &folder, name))
            .unwrap_or_default()
    });
    let mut replace = use_signal(|| false);
    let current = phase();
    let can = crate::content::use_allowed(session.catalog, &["asset.register"])();
    let blocked = current.busy() || !can;
    let start = move |_| {
        if blocked || phase.peek().busy() {
            return;
        }
        let Some(bytes) = source.peek().clone() else {
            return;
        };
        let (Some((name, size)), target) = (phase.peek().file(), path.peek().trim().to_owned())
        else {
            return;
        };
        let kind = if checked {
            "blockbench"
        } else {
            used_as(&name, &texture)
        }
        .to_owned();
        let overwrite = *replace.peek();
        let client = (session.client)();
        // Lock the selection synchronously, before a second click can start
        // another upload of the same file.
        phase.set(Phase::Sending {
            name,
            size,
            percent: 0,
        });
        spawn(async move {
            if let Ok(entry) = upload_asset(client, phase, bytes, target, kind, overwrite).await
                && let Some(on_done) = on_done
            {
                on_done.call(entry);
            }
        });
    };
    rsx! {
        div { class: "ce-upload k-stack", role: "group", aria_label: "{label}",
            if checked {
                match &current {
                    Phase::Sending { name, percent, .. } => rsx! {
                        atoll_ui::Progress { label: "Uploading {name}", value: f64::from(*percent) }
                    },
                    Phase::Confirming { .. } => rsx! { p { aria_busy: "true", "Checking the project…" } },
                    Phase::Failed { message, .. } => rsx! { p { class: "ui-field-error", role: "alert", "{message}" } },
                    _ if !can => rsx! { p { class: "ui-field-help", "Ask an administrator for permission to save models." } },
                    _ => rsx! {},
                }
            } else {
              FileDropzone { id: id.clone(), label: label.clone(), accept, max_bytes: MAX_ASSET_BYTES,
                disabled: blocked,
                hint: if can { "Atoll checks each file before saving it." } else { "Ask someone with permission to add files." },
                files: current.entry(),
                on_remove: {
                    let mut phase = phase;
                    move |_| { phase.set(Phase::Idle); source.set(None); }
                },
                on_choose: {
                    let mut phase = phase;
                    let folder = folder.clone();
                    move |files: Vec<ChosenFile>| {
                        let Some(file) = files.into_iter().next() else { return };
                        path.set(suggest_path("custom", &folder, &file.name));
                        replace.set(false);
                        source.set(Some(Source::chosen(&file)));
                        phase.set(Phase::Chosen { name: file.name.clone(), size: file.size });
                    }
                }
              }
            }
            if can && matches!(current, Phase::Chosen { .. } | Phase::Failed { .. }) {
                Details { label: "File destination",
                    TextField { id: "{id}-path", label: "Library path", value: path(), disabled: blocked,
                        on_edit: move |value| { path.set(value); replace.set(false); } }
                    Checkbox { id: "{id}-replace", label: REPLACE_LABEL, checked: replace(), hint: REPLACE_HINT,
                        disabled: blocked, on_toggle: move |on| replace.set(on) }
                }
                if replace() {
                    p { class:"ui-field-help", "Replacing " code { "{path}" } }
                }
                Button { id: "{id}-save",
                    label: if replace() { "Replace file" } else if checked { "Save to library" } else { "Upload to library" },
                    variant: if checked { ButtonVariant::Game } else { ButtonVariant::Secondary }, icon: Glyph::Plus,
                    disabled: blocked || path().trim().is_empty(), on_press: start }
            }
            if let Phase::Done { result, .. } = &current {
                if checked {
                    p { role: "status", "Saved to the asset library." }
                    p { class: "ui-field-help", "Choose it under Model for items, blocks or furniture." }
                    {file_details(result["path"].as_str().unwrap_or_default(), result["hash"].as_str().unwrap_or_default())}
                } else {
                    p { role: "status", class: "ui-field-help",
                        "Stored as " code { {result["path"].as_str().unwrap_or_default().to_owned()} }
                    }
                }
                EmbeddedTextures { entry: result.clone() }
            }
        }
    }
}

/// One row of `asset.list`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Asset {
    pub path: String,
    pub hash: String,
    pub kind: String,
}

const FILE_LIMIT: usize = 200;

#[derive(Deserialize)]
struct Files {
    items: Vec<Asset>,
    total: usize,
}

pub(crate) async fn list(client: &Client, kinds: &[&str]) -> Result<Vec<Asset>, ApiError> {
    matching(client, kinds, "").await
}

/// The host supports a name filter, but no continuation cursor. If the
/// shared page is incomplete, fetch a separate page for each accepted
/// format so unrelated files can't hide all of the relevant matches.
async fn matching(client: &Client, kinds: &[&str], query: &str) -> Result<Vec<Asset>, ApiError> {
    gather(kinds, async |kind: Option<&str>| {
        let input = json!({"limit": FILE_LIMIT, "kind":kind, "query":query});
        client
            .read::<Files>("asset.list", &input)
            .await
            .map(|r| r.output)
    })
    .await
}

async fn gather(
    kinds: &[&str],
    read: impl AsyncFn(Option<&str>) -> Result<Files, ApiError>,
) -> Result<Vec<Asset>, ApiError> {
    let kind = if let [kind] = kinds {
        Some(*kind)
    } else {
        None
    };
    let mut page = read(kind).await?;
    if kinds.len() > 1 && page.total > page.items.len() {
        page.items.clear();
        for &kind in kinds {
            page.items.extend(read(Some(kind)).await?.items);
        }
        page.items.sort_by(|a, b| a.path.cmp(&b.path));
    } else if !kinds.is_empty() {
        page.items.retain(|row| kinds.contains(&row.kind.as_str()));
    }
    Ok(page.items)
}

pub(crate) fn is_item_picture(path: &str) -> bool {
    path.strip_prefix("studio:models/item/picture_")
        .and_then(|file| file.strip_suffix(".json"))
        .is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn file_name(path: &str) -> &str {
    if is_item_picture(path) {
        return "Item picture";
    }
    path.rsplit(['/', ':']).next().unwrap_or(path)
}

fn binding(asset: &Asset) -> Value {
    json!({"path":asset.path, "hash":asset.hash})
}

/// Library formats that fit a field, from its payload path.
pub(crate) fn kinds_for(path: &str) -> (&'static [&'static str], &'static str, &'static str) {
    match path {
        "/rig" => return (&["blockbench"], ".bbmodel", "models"),
        "/block_model" => return (&["model", "texture"], ".json,.png", "models"),
        _ => {}
    }
    let last = path.rsplit('/').next().unwrap_or_default();
    // Inside these maps the name is chosen by the author. A texture called
    // "model" and a glyph called "sound" are both still images.
    if !path.contains("/textures/") && !path.contains("/glyphs/") {
        if last == "model" || path.contains("/model") {
            return (&["blockbench", "model"], ".bbmodel,.json", "models");
        }
        if path.contains("sound") || path.contains("asset") {
            return (&["sound"], ".ogg", "sounds");
        }
    }
    (&["texture", "font_bitmap"], ".png", "textures")
}

/// An asset binding field: pick from the library or upload a new file. It
/// writes `{path, hash}`; nobody types a hash.
#[component]
pub(crate) fn AssetField(
    id: String,
    label: String,
    field: String,
    value: Value,
    error: Option<String>,
    #[props(default)] texture: String,
    #[props(default)] choose_only: bool,
    /// Upload is part of the ordinary editor, even with technical details off.
    #[props(default)]
    inline_upload: bool,
    on_select: EventHandler<Value>,
) -> Element {
    let session = use_context::<Session>();
    let (kinds, accept, folder) = kinds_for(&field);
    let mut query = use_signal(String::new);
    let mut search_all = use_signal(|| false);
    let mut uploading = use_signal(|| None::<bool>);
    let item_model = !choose_only && texture == "item" && field == "/model";
    let mut assets = use_resource(move || async move {
        let client = (session.client)();
        let term = query();
        let result = if term.trim().is_empty() {
            list(&client, kinds).await
        } else {
            #[cfg(target_arch = "wasm32")]
            gloo_timers::future::TimeoutFuture::new(250).await;
            matching(&client, kinds, term.trim()).await
        };
        if result.as_ref().is_ok_and(|rows| rows.len() >= FILE_LIMIT) {
            search_all.set(true);
        }
        result.map_err(|e| e.message)
    });
    let path = value["path"].as_str().unwrap_or_default();
    let hash = value["hash"].as_str().unwrap_or_default();
    let result = assets.read();
    let rows = result.as_ref().and_then(|r| r.as_ref().ok());
    let outdated = !hash.is_empty()
        && rows.is_some_and(|rows| rows.iter().any(|a| a.path == path && a.hash != hash));
    let mut choices = rows
        .into_iter()
        .flatten()
        .map(|a| {
            Choice::new(
                a.path.clone(),
                if is_item_picture(&a.path) {
                    "Item picture".to_owned()
                } else {
                    a.path.clone()
                },
            )
        })
        .collect::<Vec<_>>();
    // A library path must have a namespace. This action cannot mask a file.
    const UPLOAD: &str = ":upload";
    if item_model {
        choices.insert(0, Choice::new(UPLOAD, "Upload a new file…"));
    }
    let selected = (!path.is_empty()).then(|| Choice::new(path, file_name(path)));
    let pick = move |choice: String| {
        if item_model && choice == UPLOAD {
            uploading.set(Some(true));
        } else if !assets.pending()
            && let Some(Ok(rows)) = assets.peek().as_ref()
            && let Some(asset) = rows.iter().find(|a| a.path == choice)
        {
            on_select.call(binding(asset));
        }
    };
    let hint = if outdated {
        Some("This file changed in the library. Choose it again to use the new copy.".to_owned())
    } else if item_model && hash.is_empty() {
        Some("Choose a model or add one.".to_owned())
    } else if hash.is_empty() {
        Some("Choose a file from the library.".to_owned())
    } else {
        None
    };
    let upload = rsx! {
        AssetUpload { id: "{id}-upload", label: "New file for {label}", accept, folder,
            texture: texture.clone(),
            on_done: move |entry: Value| {
                assets.restart();
                on_select.call(json!({"path": entry["path"], "hash": entry["hash"]}));
            } }
    };
    rsx! {
        div { class: "ce-asset-field k-stack",
            if search_all() {
                SearchField { id: "{id}-search", label: "Find a file", value: query(),
                    placeholder: "Name or path", on_edit: move |term| query.set(term) }
                if let Some(Err(message)) = result.as_ref() {
                    Trouble { title: "Couldn’t load files", body: message.clone(), on_retry: move |_| assets.restart() }
                } else {
                    Select { id: id.clone(), label: label.clone(), value: "",
                        disabled: assets.state().cloned() == UseResourceState::Pending || choices.is_empty(),
                        options: {
                            let mut options = vec![Choice {
                                id: String::new(),
                                label: if choices.is_empty() { "No matches".into() } else {
                                    selected.map_or_else(|| "Choose a file".into(), |choice| choice.label)
                                },
                                disabled: true,
                            }];
                            options.extend(choices);
                            options
                        },
                        hint, error, on_select: pick }
                    if rows.is_some_and(|items| items.len() >= FILE_LIMIT) {
                        p { class: "ui-field-help", "Search by name or path to find files beyond the first 200 of each format." }
                    }
                }
            } else {
                ComboBox { id: id.clone(), label: label.clone(), selected, error, hint,
                    options: match result.as_ref() {
                        Some(Ok(_)) => ReadState::Ready(choices),
                        Some(Err(message)) => ReadState::Failed { message: message.clone() },
                        None => ReadState::Loading,
                    },
                    on_retry: move |_| assets.restart(), on_select: pick }
            }
            if item_model {
                if let Some(open) = uploading() {
                    div { hidden:!open,
                        {upload}
                        Button { label:"Close upload",variant:ButtonVariant::Quiet,on_press:move |_|uploading.set(Some(false)) }
                    }
                }
                if uploading() != Some(true) && matches!(result.as_ref(),Some(Err(_))) {
                    Button { label:"Upload a new file",on_press:move |_|uploading.set(Some(true)) }
                }
            } else if !choose_only {
                if !hash.is_empty() { {file_details(path, hash)} }
                if inline_upload {
                    details { class:"ui-disclosure", summary { "Upload a new file" } {upload} }
                } else {
                    Details { label: "Upload a new file", open: false, {upload} }
                }
            }
        }
    }
}

/// Upload a world ZIP and import it as a new map.
#[component]
pub(crate) fn WorldImport(on_imported: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let mut phase = use_signal(|| Phase::Idle);
    let mut source = use_signal(|| None::<Source>);
    let mut name = use_signal(String::new);
    let mut category = use_signal(String::new);
    let mut job = use_signal(|| None::<String>);
    let mut left_out = use_signal(|| Value::Null);
    let current = phase();
    let can = crate::content::use_allowed(session.catalog, &["map.import"])();
    let start = move |_| {
        let (Some(bytes), Some((file, size))) = (source.peek().clone(), phase.peek().file()) else {
            return;
        };
        let client = (session.client)();
        let map_name = name.peek().trim().to_owned();
        let group = category.peek().trim().to_owned();
        job.set(None);
        left_out.set(Value::Null);
        spawn(async move {
            phase.set(Phase::Sending {
                name: file.clone(),
                size,
                percent: 0,
            });
            let outcome = async {
                let receipt = send(&client, "world", &file, size, &bytes, |percent| {
                    phase.set(Phase::Sending { name: file.clone(), size, percent })
                })
                .await?;
                phase.set(Phase::Confirming { name: file.clone(), size });
                left_out.set(receipt["findings"].clone());
                let reference = change(&client, "map.import", json!({
                    "name": map_name,
                    "category": (!group.is_empty()).then_some(group),
                    "upload": receipt["map_upload"],
                })).await?;
                // The host's job worker checks and publishes the world.
                for _ in 0..600 {
                    let state = client.read::<Value>("job.get", &reference).await?.output;
                    let label = state["state"].as_str().unwrap_or_default().to_owned();
                    job.set(Some(label.clone()));
                    match label.as_str() {
                        "queued" | "running" => {}
                        "committed" => return Ok(state),
                        _ => return Err(ApiError::new(ErrorCode::InvalidInput,
                            "The host could not import this world. Check that the ZIP holds one Java world.")),
                    }
                    #[cfg(target_arch = "wasm32")]
                    gloo_timers::future::TimeoutFuture::new(1000).await;
                }
                Ok(Value::Null)
            }.await;
            if outcome.is_ok() {
                on_imported.call(());
            }
            phase.set(match outcome {
                Ok(result) => Phase::Done {
                    name: file,
                    size,
                    result,
                },
                Err(error) => Phase::Failed {
                    name: file,
                    size,
                    message: error.message,
                },
            });
        });
    };
    rsx! {
        section { class: "ui-stack map-import", aria_label: "Import world",
            p { class: "ui-field-help", "Use one Java world with level.dat at the root or one folder deep. Atoll checks every file." }
            FileDropzone { id: "map-import-file", label: "World ZIP", accept: ".zip", max_bytes: MAX_WORLD_BYTES,
                disabled: current.busy() || !can,
                hint: if can { "Up to 1 GiB." } else { "Ask an administrator for permission to import maps." },
                files: current.entry(),
                on_remove: move |_| { phase.set(Phase::Idle); source.set(None); job.set(None); left_out.set(Value::Null); },
                on_choose: move |files: Vec<ChosenFile>| {
                    let Some(file) = files.into_iter().next() else { return };
                    if name.peek().trim().is_empty() {
                        name.set(file.name.trim_end_matches(".zip").to_owned());
                    }
                    source.set(Some(Source::chosen(&file)));
                    phase.set(Phase::Chosen { name: file.name.clone(), size: file.size });
                } }
            if !can {
                Details { label:"Required permission", code { "maps.write" } }
            }
            div { class: "ui-row",
                TextField { id: "map-import-name", label: "Map name", value: name(), required: true, disabled:current.busy(),
                    on_edit: move |v| name.set(v) }
                TextField { id: "map-import-category", label: "Category (optional)", value: category(), disabled:current.busy(),
                    on_edit: move |v| category.set(v) }
            }
            if let Some(state) = job() { p { role: "status", "Import job: {state}" } }
            LeftOut { findings: left_out() }
            Button { label: "Import world", icon: Glyph::Plus, variant: ButtonVariant::Primary,
                disabled: !can || current.busy() || source.read().is_none() || name().trim().is_empty(),
                on_press: start }
        }
    }
}
