//! Content editors for items, blocks and furniture: semantic checks from
//! `atoll-content` next to each field and a live 3D preview drawn from
//! `atoll-model` geometry. Drafts, review and release stay in Kraken.

pub(crate) mod block;
pub(crate) mod facts;
pub(crate) mod give;
pub(crate) mod java;
pub(crate) mod mob;
pub(crate) mod model;
pub(crate) mod project;
pub(crate) mod raster;
pub(crate) mod rig;
pub(crate) mod sample;
pub(crate) mod servers;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
pub(crate) mod viewport;

use std::{collections::BTreeMap, rc::Rc};

use atoll_content::{Block, Diagnostic, Furniture, Item, Severity};
use atoll_model::rig::Motion;
use atoll_ui::{
    AlertTone, Banner, Button, ButtonVariant, Choice, ChosenFile, ContextMenu, FileDropzone,
    FileEntry, FileStatus, Glyph, MenuItem, Select, Status, StatusPill, Tag, TagTone,
    page::Details,
};
use dioxus::prelude::*;
use serde_json::Value;

use model::{Finding, Loaded, Triangle};

/// Reads should follow their own permission boundary. Updating another
/// operation's description or grants must not start another directory load.
pub(crate) fn use_allowed(
    catalog: Signal<Vec<atoll_types::OperationDescriptor>>,
    names: &'static [&'static str],
) -> Memo<bool> {
    use_memo(move || {
        let catalog = catalog.read();
        names
            .iter()
            .all(|name| catalog.iter().any(|op| op.name == *name))
    })
}

/// For checks that authorize an action, also expose the request state.
/// Keep the previous answer readable but block the action until it is fresh.
pub(crate) fn use_check<
    T: 'static,
    F: Future<Output = Result<T, atoll_types::ApiError>> + 'static,
>(
    mut load: impl FnMut() -> F + 'static,
) -> (Signal<crate::live::Kept<T>>, Resource<()>) {
    let mut snapshot = use_signal(crate::live::Kept::default);
    let request = use_resource(move || {
        let response = load();
        async move {
            let result = response.await;
            snapshot.write().update(result);
        }
    });
    (snapshot, request)
}

/// Kraken family for furniture. Its model and boxes are under `shape`.
pub(crate) const FURNITURE: &str = "atoll.furniture";

/// Largest accepted `.bbmodel`, the importer's own limit.
pub(crate) const MAX_MODEL_BYTES: u64 = 16 * 1024 * 1024;

/// Content families with a typed editor and a model preview.
pub(crate) fn supported(schema: &str) -> bool {
    matches!(schema, "atoll.item" | "atoll.block" | FURNITURE)
}

/// Shared, immutable data in component props, compared by identity.
#[derive(Debug)]
pub(crate) struct Shared<T>(pub Rc<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Shared<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Rc::new(value))
    }
}

fn keep(diagnostics: Vec<Diagnostic>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for d in diagnostics {
        if d.severity == Severity::Error {
            out.entry(d.path).or_insert(d.message);
        }
    }
    out
}

/// Semantic findings from the content model, keyed by payload JSON Pointer
/// so the form shows each one next to its field. Structural problems stay
/// with the schema form, which reports them first.
pub(crate) fn errors(schema: &str, payload: &Value) -> BTreeMap<String, String> {
    match schema {
        "atoll.item" => serde_json::from_value::<Item>(payload.clone())
            .map(|d| keep(d.analyze().1))
            .unwrap_or_default(),
        "atoll.block" => serde_json::from_value::<Block>(payload.clone())
            .map(|d| keep(d.analyze().1))
            .unwrap_or_default(),
        "atoll.scene" => serde_json::from_value::<atoll_content::Scene>(payload.clone())
            .map(|d| keep(d.analyze().1))
            .unwrap_or_default(),
        "atoll.rig" => serde_json::from_value::<atoll_content::Rig>(payload.clone())
            .map(|d| keep(d.analyze().1))
            .unwrap_or_default(),
        "atoll.sound_emitter" => {
            serde_json::from_value::<atoll_content::SoundEmitter>(payload.clone())
                .map(|d| keep(d.analyze().1))
                .unwrap_or_default()
        }
        "atoll.sound" => serde_json::from_value::<atoll_content::Sound>(payload.clone())
            .map(|d| keep(d.analyze().1))
            .unwrap_or_default(),
        "atoll.mob" => serde_json::from_value::<atoll_content::Mob>(payload.clone())
            .map(|d| keep(d.analyze().1))
            .unwrap_or_default(),
        FURNITURE => serde_json::from_value::<Furniture>(payload["shape"].clone())
            .map(|d| {
                keep(d.analyze().1)
                    .into_iter()
                    .map(|(path, message)| (format!("/shape{path}"), message))
                    .collect()
            })
            .unwrap_or_default(),
        _ => BTreeMap::new(),
    }
}

/// Furniture display transform from a payload, applied to the preview.
pub(crate) fn furniture_transform(payload: &Value) -> Option<atoll_model::rig::Affine> {
    let display = serde_json::from_value::<Furniture>(payload["shape"].clone())
        .ok()?
        .display;
    let v = |a: [f32; 3]| a.map(f64::from);
    let scale = f64::from(display.scale);
    Some(atoll_model::rig::Affine::trs(
        v(display.translation),
        v(display.rotation),
        [scale; 3],
    ))
}

/// Read a chosen file. Native builds and SSR tests never read files.
pub(crate) async fn read_file(file: &ChosenFile) -> Result<Vec<u8>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let buffer = wasm_bindgen_futures::JsFuture::from(file.file.array_buffer())
            .await
            .map_err(|_| "The browser could not read this file.".to_owned())?;
        Ok(js_sys::Uint8Array::new(&buffer).to_vec())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = file;
        Err("Files are read in the browser only.".into())
    }
}

/// Model file state shared by the editor preview and the model page. This is
/// a browser-side import only; storing in the library is a separate step.
#[derive(Clone, PartialEq)]
pub(crate) enum Upload {
    Empty,
    Reading(String, u64),
    Loaded(String, Shared<Loaded>),
    Rejected(String, model::Rejected),
}

impl Upload {
    pub(crate) fn entry(&self) -> Vec<FileEntry> {
        let (name, size, status) = match self {
            Self::Empty => return Vec::new(),
            Self::Reading(name, size) => (name, *size, FileStatus::Uploading(None)),
            // Read and checked here; "Uploaded" is reserved for the host's answer.
            Self::Loaded(name, loaded) => (name, loaded.0.bytes.len() as u64, FileStatus::Queued),
            Self::Rejected(name, rejected) => {
                (name, 0, FileStatus::Error(rejected.summary.clone()))
            }
        };
        vec![FileEntry {
            id: "model".into(),
            name: name.clone(),
            size,
            status,
        }]
    }

    pub(crate) fn loaded(&self) -> Option<Shared<Loaded>> {
        match self {
            Self::Loaded(_, loaded) => Some(loaded.clone()),
            _ => None,
        }
    }

    /// Import bytes in the browser with the server's importer and baker.
    pub(crate) fn from_bytes(name: String, bytes: &[u8]) -> Self {
        match Loaded::from_bbmodel(bytes) {
            Ok(loaded) => Self::Loaded(name, Shared::new(loaded)),
            Err(rejected) => Self::Rejected(name, rejected),
        }
    }
}

/// A model picker that imports the chosen file in the browser: a `.bbmodel`,
/// and with `java` also a Java model JSON whose variables these textures bind.
#[component]
pub(crate) fn ModelPicker(
    id: String,
    label: String,
    upload: Signal<Upload>,
    #[props(!optional, default)] java: Option<java::Bound>,
) -> Element {
    let mut upload = upload;
    let session = try_use_context::<crate::workspace::Session>();
    let accept = if java.is_some() {
        ".bbmodel,.json"
    } else {
        ".bbmodel"
    };
    rsx! {
        div { class: "ce-picker",
        FileDropzone { id, label, accept, max_bytes: MAX_MODEL_BYTES,
            hint: "Only you see this preview. Save to the library for use in game.",
            files: upload.read().entry(),
            on_remove: move |_| upload.set(Upload::Empty),
            on_choose: move |files: Vec<ChosenFile>| {
                let Some(file) = files.into_iter().next() else { return };
                upload.set(Upload::Reading(file.name.clone(), file.size));
                let java = java.clone();
                spawn(async move {
                    let next = match read_file(&file).await {
                        Ok(bytes) if let Some(bound) = &java && java::is_model(&bytes) => {
                            let client = session.map(|session| (session.client)());
                            java::load(client.as_ref(), file.name.clone(), &bytes, bound).await
                        }
                        Ok(bytes) => Upload::from_bytes(file.name.clone(), &bytes),
                        Err(summary) => Upload::Rejected(file.name.clone(), model::Rejected { summary, findings: Vec::new() }),
                    };
                    upload.set(next);
                });
            }
        }
            Button { id: "ce-model-sample", label: "Load generated sample", variant: ButtonVariant::Secondary,
                on_press: move |_| upload.set(match sample::project() {
                    Some(bytes) => Upload::from_bytes(sample::NAME.into(), &bytes),
                    None => Upload::Rejected(sample::NAME.into(), model::Rejected { summary: "The sample could not be generated.".into(), findings: Vec::new() }),
                }) }
        }
    }
}

/// Mount an expensive form only on the first request. Keep it mounted so
/// closing it cannot drop a pending delivery, typed values or the result.
#[component]
pub(crate) fn OnDemand(
    id: String,
    label: String,
    #[props(default)] disabled: bool,
    children: Element,
) -> Element {
    let mut shown = use_signal(|| None::<bool>);
    let open = shown() == Some(true);
    let controls = format!("{id}-form");
    rsx! {
        div { class:"kr-stack",
            div { class:"ui-row",
                Button { id, label, expanded:open, controls:controls.clone(), disabled,
                    on_press:move |_|shown.set(Some(!open)) }
            }
            div { id:controls, hidden:!open,
                if shown().is_some() { {children} }
            }
        }
    }
}

/// Import findings with their source pointers.
#[component]
pub(crate) fn Findings(findings: Vec<Finding>, summary: Option<String>) -> Element {
    if findings.is_empty() && summary.is_none() {
        return rsx! {};
    }
    rsx! {
        div { class: "ce-findings", role: "group", aria_label: "Import diagnostics",
            if let Some(summary) = summary {
                Banner { tone: AlertTone::Danger, title: "This model cannot be imported", body: summary }
            }
            if !findings.is_empty() {
                ul { class: "ce-finding-list",
                    for (i, f) in findings.iter().enumerate() {
                        li { key: "{i}", class: "ce-finding",
                            match f.severity {
                                "error" => rsx! { Tag { label: "Error", tone: TagTone::Red } },
                                "warning" => rsx! { Tag { label: "Warning", tone: TagTone::Amber } },
                                _ => rsx! { span { class: "ui-field-help", "Info" } },
                            }
                            code { "{f.path}" }
                            span { "{f.message}" }
                        }
                    }
                }
            }
        }
    }
}

/// Live preview beside the item, block or furniture form. It follows the
/// current payload: the model hash binding and the furniture transform.
#[component]
pub(crate) fn ContentPreview(
    schema: String,
    payload: Value,
    language: Option<Element>,
    sprite: Option<Element>,
) -> Element {
    let item = schema == "atoll.item";
    let mut tool = use_signal(String::new);
    let active = tool();
    let upload = use_signal(|| Upload::Empty);
    let mut appearance = use_signal(|| 0usize);
    let looks = if schema == "atoll.block" {
        block::appearances(&payload)
    } else {
        vec![block::Appearance {
            model: if schema == FURNITURE {
                payload["shape"]["model"].clone()
            } else {
                payload["model"].clone()
            },
            ..Default::default()
        }]
    };
    let index = if appearance() < looks.len() {
        appearance()
    } else {
        0
    };
    let look = looks.get(index).cloned().unwrap_or_default();
    let expected = look.model["hash"].as_str().unwrap_or_default().to_owned();
    let path = look.model["path"].as_str().unwrap_or_default().to_owned();
    // Load the bound library asset from the host, under the session's scope.
    let session = try_use_context::<crate::workspace::Session>();
    let textures = java::bound(&payload);
    let flat = sprite.is_some();
    let binding = (expected.clone(), path.clone(), textures.clone(), flat);
    let mut bound = use_resource(use_reactive!(|binding| async move {
        let (hash, path, textures, flat) = binding;
        let session = session?;
        if flat || hash.len() != 64 {
            return None;
        }
        let client = (session.client)();
        Some(match client.asset_bytes(&hash).await {
            Ok(bytes) if java::is_model(&bytes) => {
                java::load(Some(&client), path, &bytes, &textures).await
            }
            Ok(bytes) => {
                let bound = textures.into_iter().map(|(slot, (_, hash))| (slot, hash));
                project::load(&client, path, &bytes, &bound.collect()).await
            }
            Err(error) => Upload::Rejected(
                path,
                model::Rejected {
                    summary: error.message,
                    findings: Vec::new(),
                },
            ),
        })
    }));
    let local = if flat && active != "local" {
        Upload::Empty
    } else {
        upload()
    };
    let loading = expected.len() == 64
        && matches!(local, Upload::Empty)
        && bound.state().cloned() != UseResourceState::Ready;
    let state = match (local, bound.read().clone().flatten()) {
        (Upload::Empty, _) if flat => Upload::Empty,
        (Upload::Empty, _) if loading => Upload::Empty,
        (Upload::Empty, Some(from_host)) => from_host,
        (local, _) => local,
    };
    let transform = if schema == FURNITURE {
        furniture_transform(&payload)
    } else {
        None
    };
    let geometry = state.loaded().map(|loaded| {
        let mut triangles = loaded.0.triangles(Motion::Rest).unwrap_or_default();
        if let Some(t) = transform {
            for tri in &mut triangles {
                tri.positions = tri.positions.map(|p| t.transform_point(p));
            }
        }
        block::turn(&loaded.0, &mut triangles, look.turns);
        (loaded, Shared::new(triangles))
    });
    let framing = |loaded: &Loaded, triangles: &[Triangle]| {
        let camera = raster::Camera::framing(triangles);
        if loaded.is_java() {
            camera.inventory()
        } else {
            camera
        }
    };
    let (guides, mut legend) = guides(&schema, &payload);
    if schema == "atoll.block" {
        legend.push(look.describe());
    }
    let noun = match schema.as_str() {
        "atoll.item" => "item",
        "atoll.block" => "block",
        _ => "furniture",
    };
    let loaded = geometry.is_some();
    let local_file = rsx! {
        p { class: "ui-field-help",
            if path.is_empty() { "Choose a Blockbench project (.bbmodel) or a Java model (.json)." }
            else if flat { "Choose a file to compare with the item picture." }
            else if expected.len() == 64 { "Choose a file to compare with {path}." }
            else { "Choose {path} to preview it." }
        }
        ModelPicker { id: "ce-model-file", label: "Preview model", upload, java: Some(textures) }
    };
    rsx! {
        section { class: "ce-preview", aria_label: "3D preview",
            if item {
                div { class: if loaded || flat { "ce-picture-tools" } else { "ce-preview-tools" },
                    ContextMenu { id:"ce-tools", label:"More actions", icon:Glyph::More, subject:"Item preview",
                        items: {
                            let mut tools = Vec::new();
                            if loaded { tools.push(MenuItem::new("view","View details")); }
                            if loaded || !flat && !path.is_empty() { tools.push(MenuItem::new("model","Model details")); }
                            tools.push(MenuItem::new("local","Preview a file from this computer"));
                            if language.is_some() { tools.push(MenuItem::new("language","Language preview")); }
                            tools
                        },
                        on_select:move |action:String| tool.set(action)
                    }
                }
            }
            if let Some(text) = base_look(&schema, &payload) {
                p { id: "ce-base-look", class: "ui-field-help", role: "note", "{text}" }
            }
            if schema == "atoll.block" && path.ends_with(".bbmodel") {
                Banner { tone: AlertTone::Warning, title: "This block cannot be built into a pack",
                    body: "Export a Java block model (.json) from Blockbench and choose it under Model." }
            }
            if looks.len() > 1 {
                Select { id: "ce-appearance", label: "Appearance", value: index.to_string(),
                    options: looks.iter().enumerate().map(|(i, look)| Choice::new(i.to_string(), look.label.clone())).collect::<Vec<_>>(),
                    on_select: move |value: String| appearance.set(value.parse().unwrap_or_default()) }
            }
            match (&state, geometry) {
                (Upload::Empty, _) if flat => rsx! { {sprite} },
                (Upload::Loaded(_, _), Some((loaded, triangles))) => rsx! {
                    viewport::Viewport { key: "{loaded.0.digest}", id: "ce-viewport", label: "Preview of the {noun} model",
                        framing: framing(&loaded.0, &triangles.0), triangles: triangles.clone(), images: Shared(Rc::new(loaded.0.images.clone())),
                        lines: Shared::new(guides.clone()), legend: legend.clone(),
                        view_details:item.then_some(active == "view") }
                    if !expected.is_empty() && loaded.0.digest != expected {
                        StatusPill { status: Status::Degraded, label: "This preview differs from the selected model." }
                    }
                    Findings { findings: loaded.0.findings() }
                    if !item || active == "model" {
                        {
                            let facts = rsx! {
                                if !expected.is_empty() && loaded.0.digest == expected {
                                    p { class: "ui-field-help", "Matches the selected model" }
                                }
                                facts::ModelFacts { loaded: loaded.clone(), triangles }
                                atoll_ui::page::CopyField { label:"File hash", value:loaded.0.digest.clone(), compact:true }
                            };
                            if item { facts } else { rsx! { Details { label:"Model details", {facts} } } }
                        }
                    }
                },
                (Upload::Rejected(_, rejected), _) => rsx! {
                    Findings { findings: rejected.findings.clone(), summary: rejected.summary.clone() }
                    if matches!(upload(), Upload::Empty) {
                        div { class:"ui-row", Button { label:"Try again", on_press:move |_|bound.restart() } }
                    }
                },
                (Upload::Reading(..), _) => rsx! { p { aria_busy: "true", "Importing model…" } },
                _ if loading => rsx! { p { aria_busy:"true", "Loading the selected model…" } },
                _ if schema == "atoll.item" && path.is_empty() => rsx! {},
                _ => rsx! { viewport::Placeholder {} },
            }
            if !item {
                Details { label:"Preview a file from this computer", {local_file} }
            } else if !active.is_empty() {
                if active == "model" && !flat && !path.is_empty() {
                    atoll_ui::page::CopyField { label:"Library path", value:path.clone(), compact:true }
                    if !expected.is_empty() && state.loaded().is_none_or(|file| file.0.digest != expected) {
                        atoll_ui::page::CopyField { label:"Selected file hash", value:expected.clone(), compact:true }
                    }
                } else if active == "local" {
                    {local_file}
                } else if active == "language" {
                    {language}
                }
                Button { label:"Close preview options", icon:Glyph::Close, variant:ButtonVariant::Quiet,
                    on_press:move |_|tool.set(String::new()) }
            }
        }
    }
}

/// An item without a model looks like its base material. The model is optional.
pub(crate) fn base_look(schema: &str, payload: &Value) -> Option<String> {
    if schema != "atoll.item" || !payload["model"].is_null() {
        return None;
    }
    let material = payload["material"].as_str().unwrap_or_default();
    let look = match material.strip_prefix("minecraft:") {
        Some(name) if !name.is_empty() => format!("the {}", name.replace('_', " ")),
        _ if material.is_empty() => "its base material".into(),
        _ => material.to_owned(),
    };
    Some(format!(
        "This item uses the look of {look} until you add a model."
    ))
}

const GRID: [u8; 3] = [0x3a, 0x3a, 0x3a];
const COLLISION: [u8; 3] = [0xf5, 0x9e, 0x0b];
const INTERACTION: [u8; 3] = [0x38, 0xbd, 0xf8];
const SEAT: [u8; 3] = [0x22, 0xc5, 0x5e];

/// Floor grid, and for furniture its boxes and seats with a text legend.
pub(crate) fn guides(schema: &str, payload: &Value) -> (Vec<raster::Line>, Vec<String>) {
    let mut lines = raster::floor_grid(2, GRID);
    let mut legend = vec!["Grid: one block".to_owned()];
    if schema != FURNITURE {
        return (lines, legend);
    }
    let Ok(furniture) = serde_json::from_value::<Furniture>(payload["shape"].clone()) else {
        return (lines, legend);
    };
    let v = |a: [f32; 3]| a.map(f64::from);
    for b in &furniture.collision_boxes {
        lines.extend(raster::box_edges(v(b.min), v(b.max), COLLISION));
    }
    for b in &furniture.interaction_boxes {
        lines.extend(raster::box_edges(v(b.min), v(b.max), INTERACTION));
    }
    for seat in &furniture.seats {
        let [x, y, z] = v(seat.position);
        let d = 0.15;
        lines.extend(raster::box_edges(
            [x - d, y, z - d],
            [x + d, y + 2. * d, z + d],
            SEAT,
        ));
    }
    legend.push(format!(
        "Amber: {}, blue: {}, green: {}",
        atoll_ui::format_quantity(
            furniture.collision_boxes.len(),
            "collision box",
            "collision boxes"
        ),
        atoll_ui::format_quantity(
            furniture.interaction_boxes.len(),
            "interaction box",
            "interaction boxes"
        ),
        atoll_ui::format_quantity(furniture.seats.len(), "seat", "seats")
    ));
    (lines, legend)
}

/// Mesh statistics shown under the viewport and checked by tests.
pub(crate) fn summary(triangles: &[Triangle]) -> String {
    let textured = triangles.iter().filter(|t| t.image.is_some()).count();
    format!(
        "{} triangles · {} textured",
        atoll_ui::format_number(triangles.len()),
        atoll_ui::format_number(textured)
    )
}
