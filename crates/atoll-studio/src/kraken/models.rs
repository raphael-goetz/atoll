//! Model and mob workbench: `.bbmodel` import diagnostics, a rig inspector,
//! an animation timeline and "preview in game" through the actor operations.

use atoll_types::Plan;
use atoll_ui::{AlertTone, Banner, Button, ButtonVariant, Card, Glyph, Tag, TagTone, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::Cms;
use crate::content::{
    self, Findings, ModelPicker, Shared, Upload,
    facts::ModelFacts,
    raster::Camera,
    rig::{self as timeline, RigInspector, Timeline, TimelineControls},
    viewport::{Placeholder, Viewport},
};
use crate::library;

#[derive(Clone, Default, PartialEq)]
struct Target {
    group: String,
    instance: String,
    generation: String,
    release: String,
    rig: String,
    actor: String,
    position: String,
}

impl Target {
    /// Common actor request fields. Errors name the field to fix.
    fn request(&self, network: &str) -> Result<Value, String> {
        let number = |value: &str, field: &str| {
            value
                .trim()
                .parse::<u64>()
                .map_err(|_| format!("Enter a whole number for {field}."))
        };
        let required = |value: &str, field: &str| {
            let value = value.trim();
            if value.is_empty() {
                Err(format!("Enter the {field}."))
            } else {
                Ok(value.to_owned())
            }
        };
        Ok(json!({
            "network_id": network,
            "group_id": required(&self.group, "group ID")?,
            "instance_id": required(&self.instance, "instance ID")?,
            "generation": number(&self.generation, "the generation")?,
            "actor": number(&self.actor, "the actor number")?,
        }))
    }

    fn spawn(&self, network: &str) -> Result<Value, String> {
        let mut input = self.request(network)?;
        let position = self
            .position
            .split(',')
            .map(|c| c.trim().parse::<f64>())
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|p| p.len() == 3 && p.iter().all(|c| c.is_finite()))
            .ok_or("Enter the position as x, y, z in blocks.")?;
        input["release"] = json!(self.release.trim());
        input["rig"] = json!(self.rig.trim());
        input["position"] = json!(position);
        if self.release.trim().is_empty() || self.rig.trim().is_empty() {
            return Err("Enter the content release and the rig's content ID.".into());
        }
        Ok(input)
    }
}

/// The step 73 page, opened from the Kraken bar as "Models".
#[component]
pub(super) fn Models() -> Element {
    let cms = use_context::<Cms>();
    let upload = use_signal(|| Upload::Empty);
    let selected = use_signal(|| 0usize);
    let timeline = use_signal(Timeline::default);
    let state = upload();
    rsx! {
        div { class: "ce-models",
            Card { title: "Model and mob editor",
                tag: rsx! { Tag { label: "Blockbench", tone: TagTone::Blue } },
                p { "Import a .bbmodel with the same importer, baker and sampler as the server. Findings point into the file." }
                ModelPicker { id: "ce-upload", label: "Blockbench project", upload }
                match &state {
                    Upload::Rejected(_, rejected) => rsx! {
                        Findings { findings: rejected.findings.clone(), summary: rejected.summary.clone() }
                    },
                    Upload::Loaded(_, loaded) => rsx! {
                        p { role: "status",
                            {format!("{} bones · {} clips · {} embedded textures", loaded.0.model().bones.len(), loaded.0.model().animations.len(), loaded.0.images.len())}
                        }
                        Findings { findings: loaded.0.findings() }
                    },
                    Upload::Reading(..) => rsx! { p { aria_busy: "true", "Importing model…" } },
                    Upload::Empty => rsx! {},
                }
                if let Upload::Loaded(name, loaded) = &state {
                    SaveToLibrary { key: "{loaded.0.digest}", name: name.clone(), loaded: loaded.clone() }
                }
            }
            if let Some(loaded) = state.loaded() {
                Workbench { key: "{loaded.0.digest}", loaded, selected, timeline }
            } else {
                Placeholder {}
            }
            PreviewInGame { clip: timeline.read().clip.clone() }
            FurnitureSetup {}
            if !cms.can("schema.list") { p { "Kraken access is required to save models as drafts." } }
        }
    }
}

/// Store the checked project in the network's asset library.
#[component]
fn SaveToLibrary(name: String, loaded: Shared<content::model::Loaded>) -> Element {
    let cms = use_context::<Cms>();
    let size = loaded.0.bytes.len() as u64;
    let phase = use_signal(|| library::Phase::Chosen {
        name: name.clone(),
        size,
    });
    let mut path = use_signal(|| library::suggest_path("custom", "models", &name));
    let mut replace = use_signal(|| false);
    let can = cms
        .session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "asset.register");
    let current = phase();
    let save = move |_| {
        let client = (cms.session.client)();
        let source = library::Source::Bytes(loaded.0.bytes.clone());
        let target = path.peek().clone();
        let overwrite = *replace.peek();
        spawn(async move {
            let kind = "blockbench".to_owned();
            let _ = library::upload_asset(client, phase, source, target, kind, overwrite).await;
        });
    };
    rsx! {
        div { class: "k-stack", role: "group", aria_label: "Save to the asset library",
            h4 { "Asset library" }
            match &current {
                library::Phase::Done { result, .. } => rsx! {
                    p { role: "status", "Uploaded as " code { {result["path"].as_str().unwrap_or_default().to_owned()} }
                        " · " code { {result["hash"].as_str().unwrap_or_default().to_owned()} } }
                    library::EmbeddedTextures { entry: result.clone() }
                    p { class: "ui-field-help", "Choose this path in an item, block or furniture model field." }
                },
                library::Phase::Sending { percent, .. } => rsx! {
                    atoll_ui::Progress { label: "Uploading {name}", value: f64::from(*percent) }
                },
                library::Phase::Confirming { .. } => rsx! { p { aria_busy: "true", "The host is checking the project…" } },
                _ => rsx! {
                    TextField { id: "ce-library-path", label: "Library path", value: path(),
                        hint: "Where content finds this model, for example mynetwork:models/lantern.bbmodel.",
                        on_edit: move |v| path.set(v) }
                    atoll_ui::Checkbox { id: "ce-library-replace", label: library::REPLACE_LABEL, checked: replace(),
                        hint: library::REPLACE_HINT, on_toggle: move |on| replace.set(on) }
                    if let library::Phase::Failed { message, .. } = &current {
                        p { class: "ui-field-error", role: "alert", "{message}" }
                    }
                    Button { label: "Save to library", icon: Glyph::Plus, variant: ButtonVariant::Primary,
                        disabled: !can || path().trim().is_empty(), on_press: save }
                    if !can { p { class: "ui-field-help", "Saving models needs the content.write permission." } }
                },
            }
        }
    }
}

#[component]
fn Workbench(
    loaded: Shared<content::model::Loaded>,
    selected: Signal<usize>,
    timeline: Signal<Timeline>,
) -> Element {
    let framing = use_hook(|| {
        Camera::framing(
            &loaded
                .0
                .triangles(atoll_model::rig::Motion::Rest)
                .unwrap_or_default(),
        )
    });
    let frame = timeline::evaluate(&loaded.0, &timeline.read());
    let images = use_hook(|| Shared::new(loaded.0.images.clone()));
    // The table describes the model, so it does not change with the pose.
    let rest = use_hook(|| {
        let rest = loaded.0.triangles(atoll_model::rig::Motion::Rest);
        Shared::new(rest.unwrap_or_default())
    });
    rsx! {
        div { class: "ce-workbench",
            match frame {
                Ok(frame) => rsx! {
                    Viewport { id: "ce-rig-viewport", label: "Posed model", framing,
                        triangles: Shared::new(frame.triangles), images,
                        lines: Shared::new(content::raster::floor_grid(2, [0x3a; 3])), legend: vec!["Grid: one block".to_owned()] }
                    RigInspector { loaded: loaded.clone(), worlds: Shared::new(frame.worlds), selected }
                },
                Err(error) => rsx! {
                    Banner { tone: AlertTone::Danger, title: "This pose cannot be sampled", body: error }
                },
            }
            TimelineControls { loaded: loaded.clone(), timeline }
            ModelFacts { loaded, triangles: rest }
        }
    }
}

/// Spawn the released rig on a running dev instance and play the selected clip.
#[component]
fn PreviewInGame(clip: String) -> Element {
    let cms = use_context::<Cms>();
    let mut target = use_signal(|| Target {
        actor: "1".into(),
        generation: "1".into(),
        position: "0.5, 64, 0.5".into(),
        ..Target::default()
    });
    let mut planned = use_signal(|| None::<(String, Value, Plan)>);
    let mut error = use_signal(|| None::<String>);
    let mut done = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);
    let network = cms.network();
    let catalog = cms.session.catalog;
    let allowed = |name: &str| catalog.read().iter().any(|op| op.name == name);
    let can_spawn = allowed("actor.spawn");
    let mut plan = move |name: &'static str, input: Result<Value, String>| {
        let input = match input {
            Ok(input) => input,
            Err(message) => return error.set(Some(message)),
        };
        error.set(None);
        done.set(None);
        pending.set(true);
        spawn(async move {
            match (cms.session.client)().plan(name, &input).await {
                Ok(plan) => planned.set(Some((name.to_owned(), input, plan))),
                Err(e) => error.set(Some(e.message)),
            }
            pending.set(false);
        });
    };
    let confirm = move |_| {
        let Some((name, input, plan)) = planned() else {
            return;
        };
        pending.set(true);
        spawn(async move {
            let client = (cms.session.client)().confirm(&plan.digest);
            match client
                .apply::<Value>(&name, &input, plan.plan_id, None)
                .await
            {
                Ok(_) => done.set(Some(format!("Queued {name} on the instance."))),
                Err(e) => error.set(Some(e.message)),
            }
            planned.set(None);
            pending.set(false);
        });
    };
    let t = target();
    let field =
        |id: &'static str, label: &'static str, value: String, set: fn(&mut Target, String)| {
            rsx! {
                TextField { id, label, value, disabled: pending(),
                    on_edit: move |v: String| set(&mut target.write(), v) }
            }
        };
    rsx! {
        Card { title: "Preview in game",
            tag: rsx! { Tag { label: "Dev server", tone: TagTone::Green } },
            p { "Spawn a released rig on a running development instance through actor.spawn, then play the timeline's clip. Use instance.list for the IDs and generation." }
            div { class: "ce-target",
                {field("ce-group", "Group ID", t.group.clone(), |t, v| t.group = v)}
                {field("ce-instance", "Instance ID", t.instance.clone(), |t, v| t.instance = v)}
                {field("ce-generation", "Generation", t.generation.clone(), |t, v| t.generation = v)}
                {field("ce-release", "Release ID", t.release.clone(), |t, v| t.release = v)}
                {field("ce-rig-id", "Rig content ID", t.rig.clone(), |t, v| t.rig = v)}
                {field("ce-actor", "Actor number", t.actor.clone(), |t, v| t.actor = v)}
                {field("ce-position", "Position (x, y, z)", t.position.clone(), |t, v| t.position = v)}
            }
            if !can_spawn {
                p { class: "ui-field-help", "Spawning actors requires the console permission on the instance's group." }
            }
            if let Some(message) = error() { p { class: "ui-field-error", role: "alert", "{message}" } }
            if let Some(message) = done() { p { role: "status", "{message}" } }
            if let Some((name, _, plan)) = planned() {
                Banner { tone: AlertTone::Warning, title: "Confirm {name}",
                    body: if plan.impact.resources.is_empty() { "Review the target instance before confirming.".to_owned() } else { plan.impact.resources.join(", ") } }
                div { class: "ui-row",
                    Button { label: "Confirm", variant: ButtonVariant::Primary, disabled: pending(), on_press: confirm }
                    Button { label: "Cancel", variant: ButtonVariant::Ghost, on_press: move |_| planned.set(None) }
                }
            } else {
                div { class: "ui-row",
                    Button { label: "Spawn actor", icon: Glyph::Play, variant: ButtonVariant::Primary,
                        disabled: pending() || !can_spawn,
                        on_press: move |_| plan("actor.spawn", target.read().spawn(&network)) }
                    Button { label: "Play clip", icon: Glyph::Play, disabled: pending() || clip.is_empty() || !allowed("actor.play"),
                        on_press: {
                            let (clip, network) = (clip.clone(), cms.network());
                            move |_| plan("actor.play", target.read().request(&network).map(|mut v| { v["clip"] = json!(clip); v }))
                        } }
                    Button { label: "Remove actor", icon: Glyph::Trash, variant: ButtonVariant::Ghost,
                        disabled: pending() || !allowed("actor.remove"),
                        on_press: { let network = cms.network(); move |_| plan("actor.remove", target.read().request(&network)) } }
                }
            }
        }
    }
}

/// Register the furniture family once, through the standard schema operation.
#[component]
fn FurnitureSetup() -> Element {
    let cms = use_context::<Cms>();
    let mut state = use_signal(|| None::<Result<String, String>>);
    let mut pending = use_signal(|| false);
    let register = move |_| {
        pending.set(true);
        spawn(async move {
            let input = json!({"schema": content::furniture_schema()});
            state.set(Some(
                cms.write("schema.register", input)
                    .await
                    .map(|_| "Registered atoll.furniture version 1. Create furniture entries from the explorer.".to_owned())
                    .map_err(|e| e.message),
            ));
            pending.set(false);
        });
    };
    rsx! {
        Card { title: "Furniture",
            tag: rsx! { Tag { label: "Not in game yet", tone: TagTone::Amber } },
            p { "Furniture definitions carry a model, a display transform, collision and interaction boxes, seats and a rotation step. Placing furniture in game is not available yet." }
            match state() {
                Some(Ok(message)) => rsx! { p { role: "status", "{message}" } },
                Some(Err(message)) => rsx! { p { class: "ui-field-error", role: "alert", "{message}" } },
                None => rsx! {},
            }
            Button { label: "Register furniture schema", icon: Glyph::Plus, disabled: pending() || !cms.can("schema.register"),
                on_press: register }
        }
    }
}
