//! Uploads to the host and the network's asset library. Files leave the
//! browser in bounded parts through the upload route; "Uploaded" appears only
//! once the host has registered the asset or staged the world.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::rc::Rc;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, ChosenFile, ComboBox, FileDropzone, FileEntry, FileStatus, Glyph,
    ReadState, TextField,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::workspace::Session;

/// Bytes per part sent to the upload route, well under its 4 MiB limit.
pub(crate) const PART_BYTES: u64 = 1024 * 1024;

/// Largest asset file the host accepts.
pub(crate) const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;

/// Largest world ZIP the host accepts.
pub(crate) const MAX_WORLD_BYTES: u64 = 1 << 30;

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
    let handle = begun["upload"].as_str().unwrap_or_default().to_owned();
    let result = async {
        let mut offset = 0;
        while offset < size {
            let end = (offset + PART_BYTES).min(size);
            let part = source.slice(offset, end).await?;
            let state: Value = client.upload_part(&handle, offset, part).await?;
            offset = state["received"].as_u64().unwrap_or(end);
            progress((offset.saturating_mul(100) / size).min(99) as u8);
        }
        change(client, "upload.finish", json!({"upload": handle})).await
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
pub(crate) async fn upload_asset(
    client: Client,
    mut phase: Signal<Phase>,
    source: Source,
    path: String,
    used_as: String,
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
            json!({"upload": receipt["upload"], "path": path, "used_as": used_as}),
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

/// Choose a file and store it in the asset library. Calls `on_done` with
/// the registered entry, which carries the `path` and `hash` to bind.
#[component]
pub(crate) fn AssetUpload(
    id: String,
    label: String,
    accept: String,
    folder: String,
    #[props(default = "custom".to_owned())] namespace: String,
    #[props(default)] texture: String,
    on_done: EventHandler<Value>,
    #[props(default)] disabled: bool,
) -> Element {
    let session = use_context::<Session>();
    let phase = use_signal(|| Phase::Idle);
    let mut source = use_signal(|| None::<Source>);
    let mut path = use_signal(String::new);
    let current = phase();
    let can = session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "asset.register");
    let start = move |_| {
        let Some(bytes) = source.peek().clone() else {
            return;
        };
        let (Some((name, _)), target) = (phase.peek().file(), path.peek().clone()) else {
            return;
        };
        let kind = used_as(&name, &texture).to_owned();
        let client = (session.client)();
        spawn(async move {
            if let Ok(entry) = upload_asset(client, phase, bytes, target, kind).await {
                on_done.call(entry);
            }
        });
    };
    rsx! {
        div { class: "ce-upload", role: "group", aria_label: "{label}",
            FileDropzone { id: id.clone(), label: label.clone(), accept, max_bytes: MAX_ASSET_BYTES,
                disabled: disabled || current.busy() || !can,
                hint: if can { "Stored in this network's asset library after the host checks it." } else { "Uploading needs the content.write permission." },
                files: current.entry(),
                on_remove: {
                    let mut phase = phase;
                    move |_| { phase.set(Phase::Idle); source.set(None); }
                },
                on_choose: {
                    let mut phase = phase;
                    let folder = folder.clone();
                    let namespace = namespace.clone();
                    move |files: Vec<ChosenFile>| {
                        let Some(file) = files.into_iter().next() else { return };
                        path.set(suggest_path(&namespace, &folder, &file.name));
                        source.set(Some(Source::chosen(&file)));
                        phase.set(Phase::Chosen { name: file.name.clone(), size: file.size });
                    }
                }
            }
            if matches!(current, Phase::Chosen { .. } | Phase::Failed { .. }) {
                TextField { id: "{id}-path", label: "Library path", value: path(),
                    hint: "Where content finds this file, for example mynetwork:models/lantern.bbmodel.",
                    on_edit: move |value| path.set(value) }
                Button { label: "Upload to library", icon: Glyph::Plus, variant: ButtonVariant::Primary,
                    disabled: path().trim().is_empty(), on_press: start }
            }
            if let Phase::Done { result, .. } = &current {
                p { role: "status", class: "ui-field-help",
                    "Stored as " code { {result["path"].as_str().unwrap_or_default().to_owned()} }
                }
            }
        }
    }
}

/// One row of `asset.list`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asset {
    pub path: String,
    pub hash: String,
    pub kind: String,
}

pub(crate) async fn list(client: &Client, kinds: &[&str]) -> Result<Vec<Asset>, ApiError> {
    let output = client
        .read::<Value>("asset.list", &json!({"limit": 200}))
        .await?
        .output;
    Ok(output["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| kinds.is_empty() || kinds.iter().any(|k| row["kind"] == *k))
        .map(|row| Asset {
            path: row["path"].as_str().unwrap_or_default().to_owned(),
            hash: row["hash"].as_str().unwrap_or_default().to_owned(),
            kind: row["kind"].as_str().unwrap_or_default().to_owned(),
        })
        .collect())
}

/// Library formats that fit a field, from its payload path.
pub(crate) fn kinds_for(path: &str) -> (&'static [&'static str], &'static str, &'static str) {
    let last = path.rsplit('/').next().unwrap_or_default();
    if last == "model" || path.contains("/model") {
        (&["blockbench", "model"], ".bbmodel,.json", "models")
    } else if path.contains("sound") || path.contains("asset") {
        (&["sound"], ".ogg", "sounds")
    } else {
        (&["texture", "font_bitmap"], ".png", "textures")
    }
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
    on_select: EventHandler<Value>,
) -> Element {
    let session = use_context::<Session>();
    let (kinds, accept, folder) = kinds_for(&field);
    let mut assets = use_resource(move || async move {
        list(&(session.client)(), kinds)
            .await
            .map_err(|e| e.message)
    });
    let path = value["path"].as_str().unwrap_or_default().to_owned();
    let hash = value["hash"].as_str().unwrap_or_default().to_owned();
    let options = match &*assets.read() {
        Some(Ok(rows)) => ReadState::Ready(
            rows.iter()
                .map(|a| atoll_ui::Choice::new(a.path.clone(), a.path.clone()))
                .collect(),
        ),
        Some(Err(message)) => ReadState::Failed {
            message: message.clone(),
        },
        None => ReadState::Loading,
    };
    let selected = (!path.is_empty()).then(|| atoll_ui::Choice::new(path.clone(), path.clone()));
    let rows = assets
        .read()
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .cloned();
    rsx! {
        div { class: "ce-asset-field k-stack",
            ComboBox { id: id.clone(), label: label.clone(), options, selected, error,
                hint: "Choose a file from this network's asset library, or upload one below.",
                on_retry: move |_| assets.restart(),
                on_select: move |choice: String| {
                    if let Some(asset) = rows.iter().flatten().find(|a| a.path == choice) {
                        on_select.call(json!({"path": asset.path, "hash": asset.hash}));
                    }
                } }
            if hash.is_empty() {
                p { class: "ui-field-help", "No file is bound yet." }
            } else {
                p { class: "ui-field-help", "Bound to " code { "{path}" } " · " code { {hash.chars().take(12).collect::<String>()} } }
            }
            details { class: "ui-disclosure",
                summary { "Upload a new file" }
                AssetUpload { id: "{id}-upload", label: "New file for {label}", accept, folder,
                    texture: texture.clone(),
                    on_done: move |entry: Value| {
                        assets.restart();
                        on_select.call(json!({"path": entry["path"], "hash": entry["hash"]}));
                    } }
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
    let current = phase();
    let can = session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "map.import");
    let start = move |_| {
        let (Some(bytes), Some((file, size))) = (source.peek().clone(), phase.peek().file()) else {
            return;
        };
        let client = (session.client)();
        let map_name = name.peek().trim().to_owned();
        let group = category.peek().trim().to_owned();
        job.set(None);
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
            h3 { "Import world" }
            p { class: "ui-field-help", "Upload a ZIP of one Java world with level.dat at its root or one folder deep. The host checks every entry before the map appears." }
            div { class: "ui-row",
                TextField { id: "map-import-name", label: "Map name", value: name(), required: true,
                    on_edit: move |v| name.set(v) }
                TextField { id: "map-import-category", label: "Category (optional)", value: category(),
                    on_edit: move |v| category.set(v) }
            }
            FileDropzone { id: "map-import-file", label: "World ZIP", accept: ".zip", max_bytes: MAX_WORLD_BYTES,
                disabled: current.busy() || !can,
                hint: if can { "Up to 1 GiB." } else { "Importing needs the maps.write permission." },
                files: current.entry(),
                on_remove: move |_| { phase.set(Phase::Idle); source.set(None); job.set(None); },
                on_choose: move |files: Vec<ChosenFile>| {
                    let Some(file) = files.into_iter().next() else { return };
                    if name.peek().trim().is_empty() {
                        name.set(file.name.trim_end_matches(".zip").to_owned());
                    }
                    source.set(Some(Source::chosen(&file)));
                    phase.set(Phase::Chosen { name: file.name.clone(), size: file.size });
                } }
            if let Some(state) = job() { p { role: "status", "Import job: {state}" } }
            Button { label: "Import world", icon: Glyph::Plus, variant: ButtonVariant::Primary,
                disabled: !can || current.busy() || source.read().is_none() || name().trim().is_empty(),
                on_press: start }
        }
    }
}
