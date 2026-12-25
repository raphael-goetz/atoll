//! Model and mob workbench: `.bbmodel` import diagnostics, a rig inspector,
//! an animation timeline, the hitboxes and the behavior of a mob entry, and
//! "preview in game" through the actor and mob operations.

use std::collections::BTreeMap;

use atoll_content::{Mob, Rig};
use atoll_types::{ApiError, ErrorCode, Plan};
use atoll_ui::{
    AlertTone, Banner, Button, ButtonVariant, Card, Choice, Glyph, Select, Tag, TagTone, TextField,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Cms;
use crate::content::{
    self, Findings, ModelPicker, Shared, Upload,
    facts::ModelFacts,
    give, mob,
    model::Finding,
    raster::Camera,
    rig::{self as timeline, RigInspector, Timeline, TimelineControls},
    viewport::{Placeholder, Viewport},
};
use crate::library;

/// A mob entry with the rig it stands on.
#[derive(Clone, PartialEq)]
struct MobEntry {
    id: String,
    key: String,
    mob: Shared<Mob>,
    /// Keys of the items it drops, by ID.
    items: Shared<BTreeMap<String, String>>,
    /// The rig's model from the asset library.
    model: Upload,
}

async fn load_mob(cms: Cms, id: String) -> Result<MobEntry, ApiError> {
    let decode = |what: &str| {
        ApiError::new(
            ErrorCode::InvalidInput,
            format!("This {what} does not match its built-in type. Open it in the explorer."),
        )
    };
    let entry = cms.read("entry.get", json!({ "id": id })).await?;
    let mob = Mob::deserialize(&entry["payload"]).map_err(|_| decode("mob"))?;
    let rig = cms.read("entry.get", json!({"id": mob.model})).await?;
    let rig = Rig::deserialize(&rig["payload"]).map_err(|_| decode("mob's rig"))?;
    let mut items = BTreeMap::new();
    for drop in &mob.drops {
        let id = drop.item.to_string();
        // The table shows the ID of an item that cannot be read.
        if !items.contains_key(&id)
            && let Ok(item) = cms.read("entry.get", json!({ "id": id })).await
            && let Some(key) = item["key"].as_str()
        {
            items.insert(id, key.to_owned());
        }
    }
    let client = (cms.session.client)();
    let path = rig.model.path.to_string();
    let model = match client.asset_bytes(&rig.model.hash.to_string()).await {
        Ok(bytes) => {
            let bound = rig.textures.iter();
            let bound = bound.map(|(slot, asset)| (slot.clone(), asset.hash.to_string()));
            content::project::load(&client, path, &bytes, &bound.collect()).await
        }
        Err(error) => Upload::Rejected(
            path,
            content::model::Rejected {
                summary: error.message,
                findings: Vec::new(),
            },
        ),
    };
    Ok(MobEntry {
        id,
        key: entry["key"].as_str().unwrap_or_default().to_owned(),
        mob: Shared::new(mob),
        items: Shared::new(items),
        model,
    })
}

fn number(value: &str, field: &str) -> Result<u64, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("Enter a whole number for {field}."))
}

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
    /// The running server. Errors name the field to fix.
    fn server(&self, network: &str) -> Result<Value, String> {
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
        }))
    }

    /// Common actor request fields.
    fn request(&self, network: &str) -> Result<Value, String> {
        let mut input = self.server(network)?;
        input["actor"] = json!(number(&self.actor, "the actor number")?);
        Ok(input)
    }

    fn position(&self) -> Result<Vec<f64>, String> {
        self.position
            .split(',')
            .map(|c| c.trim().parse::<f64>())
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|p| p.len() == 3 && p.iter().all(|c| c.is_finite()))
            .ok_or_else(|| "Enter the position as x, y, z in blocks.".into())
    }

    fn spawn(&self, network: &str) -> Result<Value, String> {
        let mut input = self.request(network)?;
        input["release"] = json!(self.release.trim());
        input["rig"] = json!(self.rig.trim());
        input["position"] = json!(self.position()?);
        if self.release.trim().is_empty() || self.rig.trim().is_empty() {
            return Err("Enter the content release and the rig's content ID.".into());
        }
        Ok(input)
    }

    /// Input of `mob.spawn` for one mob entry.
    fn spawn_mob(&self, network: &str, mob: &str) -> Result<Value, String> {
        let mut input = self.server(network)?;
        if self.release.trim().is_empty() {
            return Err("Enter the release that the server runs.".into());
        }
        input["release"] = json!(self.release.trim());
        input["mob"] = json!(mob);
        input["position"] = json!(self.position()?);
        Ok(input)
    }

    /// Input of `mob.clear`, always for this one kind.
    fn clear_mob(&self, network: &str, mob: &str) -> Result<Value, String> {
        let mut input = self.server(network)?;
        input["mob"] = json!(mob);
        Ok(input)
    }
}

/// The step 73 page, opened from the Kraken bar as "Models".
#[component]
pub(super) fn Models() -> Element {
    let cms = use_context::<Cms>();
    let upload = use_signal(|| Upload::Empty);
    let mut selected = use_signal(|| 0usize);
    let mut timeline = use_signal(Timeline::default);
    let mut choice = use_signal(String::new);
    // An open plan belongs to the chosen mob and the fields as they were.
    let planned = use_signal(|| None::<Order>);
    let pending = use_signal(|| false);
    let entries = use_resource(move || async move {
        if !cms.can("entry.search") {
            return Ok(Vec::new());
        }
        cms.pages("entry.search", json!({"schema": "atoll.mob"}))
            .await
    });
    let chosen = use_resource(move || {
        let id = choice();
        async move {
            if id.is_empty() {
                return None;
            }
            Some(load_mob(cms, id).await)
        }
    });
    let mob = match chosen.read().as_ref() {
        // While another mob loads, the resource still holds the one before.
        Some(Some(Ok(mob))) if mob.id == choice() => Some(mob.clone()),
        _ => None,
    };
    let failed = match (chosen.read().as_ref(), entries.read().as_ref()) {
        (Some(Some(Err(error))), _) if !choice().is_empty() => Some(error.message.clone()),
        (_, Some(Err(error))) => Some(error.message.clone()),
        _ => None,
    };
    let mut mobs = vec![Choice::new("", "None, only a rig")];
    if let Some(Ok(rows)) = entries.read().as_ref() {
        mobs.extend(
            rows.iter()
                .filter_map(|row| Some(Choice::new(row["id"].as_str()?, row["key"].as_str()?))),
        );
    }
    // A local file wins, to compare it with the one in the library.
    let state = match (upload(), &mob) {
        (Upload::Empty, Some(mob)) => mob.model.clone(),
        (local, _) => local,
    };
    let definition = mob.as_ref().map(|mob| mob.mob.clone());
    rsx! {
        div { class: "ce-models",
            Card { title: "Model and mob editor",
                tag: rsx! { Tag { label: "Blockbench", tone: TagTone::Blue } },
                p { "Import a .bbmodel with the same importer, baker and sampler as the server. Findings point into the file." }
                Select { id: "ce-mob", label: "Mob entry", value: choice(), options: mobs,
                    disabled: pending() || planned.read().is_some(),
                    hint: "Shows the newest published revision on its rig. A server can run an older one from another release.",
                    on_select: move |id: String| {
                        choice.set(id);
                        timeline.set(Timeline::default());
                        selected.set(0);
                    } }
                if let Some(message) = failed { p { class: "ui-field-error", role: "alert", "{message}" } }
                else if !choice().is_empty() && mob.is_none() { p { aria_busy: "true", "Loading the mob…" } }
                ModelPicker { id: "ce-upload", label: "Blockbench project", upload }
                match &state {
                    Upload::Rejected(_, rejected) => rsx! {
                        Findings { findings: rejected.findings.clone(), summary: rejected.summary.clone() }
                    },
                    Upload::Loaded(_, loaded) => rsx! {
                        p { role: "status",
                            {[(loaded.0.model().bones.len(), "bone"), (loaded.0.model().animations.len(), "clip"), (loaded.0.images.len(), "texture")]
                                .map(|(n, one)| content::facts::count(n, one)).join(" · ")}
                        }
                        Findings { findings: findings(&loaded.0, definition.as_ref()) }
                    },
                    Upload::Reading(..) => rsx! { p { aria_busy: "true", "Importing model…" } },
                    Upload::Empty => rsx! {},
                }
                if let Upload::Loaded(name, loaded) = &upload() {
                    SaveToLibrary { key: "{loaded.0.digest}", name: name.clone(), loaded: loaded.clone() }
                }
            }
            if let Some(loaded) = state.loaded() {
                Workbench { key: "{loaded.0.look()}", loaded, mob: definition, selected, timeline }
            } else {
                Placeholder {}
            }
            if let Some(mob) = &mob {
                // Five columns need the width of the page, not of a grid cell.
                div { class: "ce-mob-tables",
                    mob::HitboxTable { mob: mob.mob.clone() }
                    mob::Behavior { mob: mob.mob.clone(), items: mob.items.clone() }
                }
            }
            PreviewInGame { clip: timeline.read().clip.clone(),
                mob: mob.map(|mob| (mob.id, mob.key)), planned, pending }
            FurnitureSetup {}
            if !cms.can("schema.list") { p { "Kraken access is required to save models as drafts." } }
        }
    }
}

/// Problems of the model, and of the mob that stands on it.
fn findings(loaded: &content::model::Loaded, mob: Option<&Shared<Mob>>) -> Vec<Finding> {
    let mut all = mob.map_or_else(Vec::new, |mob| mob::problems(&mob.0, loaded));
    all.extend(loaded.findings());
    all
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
    #[props(!optional)] mob: Option<Shared<Mob>>,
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
    let mut lines = content::raster::floor_grid(2, [0x3a; 3]);
    let mut legend = vec!["Grid: one block".to_owned()];
    if let (Some(mob), Ok(frame)) = (&mob, &frame) {
        let (boxes, text) = mob::outlines(&mob.0, &loaded.0, &frame.worlds);
        lines.extend(boxes);
        legend.push(text);
    }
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
                        lines: Shared::new(lines), legend }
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

/// What a person reads before the confirmation: the server's warnings, and for
/// `mob.clear` how many mobs it last reported. The label names the instance.
fn consequences(order: &Order) -> String {
    let plan = &order.plan;
    let mut parts = plan.impact.warnings.clone();
    let mobs = &plan.impact.changes["mobs"];
    if let (Some(live), Some(saved)) = (mobs["live"].as_u64(), mobs["saved"].as_u64()) {
        parts.push(format!("Last report: {live} in the world, {saved} saved."));
    }
    let instance = order.input["instance_id"].as_str();
    let others = plan.impact.resources.iter();
    parts.extend(others.filter(|id| Some(id.as_str()) != instance).cloned());
    if parts.is_empty() {
        "Review the target instance before confirming.".to_owned()
    } else {
        parts.join(" ")
    }
}

/// What an operation will do, in words. `key` names the mob entry.
fn describe(name: &str, input: &Value, key: &str) -> String {
    let word = |field: &str| match &input[field] {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let place = || {
        let axes = input["position"].as_array().into_iter().flatten();
        let axes: Vec<_> = axes.map(ToString::to_string).collect();
        format!("at {} from release {}", axes.join(", "), word("release"))
    };
    let action = match name {
        "mob.spawn" => format!("Spawn {key} {}", place()),
        "mob.clear" => format!("Remove every {key}"),
        "actor.spawn" => format!(
            "Spawn actor {} with rig {} {}",
            word("actor"),
            word("rig"),
            place()
        ),
        "actor.play" => format!("Play clip {} on actor {}", word("clip"), word("actor")),
        _ => format!("Remove actor {}", word("actor")),
    };
    format!("{action} on instance {}", word("instance_id"))
}

/// A plan that waits for its confirmation.
#[derive(Clone)]
struct Order {
    name: &'static str,
    input: Value,
    plan: Plan,
    /// What it does, from the planned input.
    label: String,
    /// An earlier confirmation got no answer.
    open: bool,
}

impl Order {
    /// What to show after a failed confirmation, and the order if it stays.
    /// It stays while its outcome is open: the same plan has the same key, so
    /// another confirmation cannot spawn a second mob.
    fn failed(mut self, error: &ApiError) -> (Option<Self>, String) {
        let open = give::is_open(error);
        if !open && !self.open {
            return (None, error.message.clone());
        }
        let look = match self.name {
            "mob.spawn" => {
                "The mob may have been spawned. Look on the server before you spawn it again."
            }
            "mob.clear" => "The mobs may have been removed. Look on the server.",
            _ => "The server may have received the order. Look there before you repeat it.",
        };
        let mut message = give::followed_by(error, look);
        if open {
            message.push_str(" Confirm sends the same order again, not a second one.");
        }
        self.open = true;
        (open.then_some(self), message)
    }
}

/// Spawn the released rig or mob on a running instance and play the
/// selected clip. `mob` is the ID and the key of the chosen mob entry.
#[component]
fn PreviewInGame(
    clip: String,
    #[props(!optional)] mob: Option<(String, String)>,
    planned: Signal<Option<Order>>,
    pending: Signal<bool>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut target = use_signal(|| Target {
        actor: "1".into(),
        generation: "1".into(),
        position: "0.5, 64, 0.5".into(),
        ..Target::default()
    });
    let (mut planned, mut pending) = (planned, pending);
    let mut error = use_signal(|| None::<String>);
    let mut done = use_signal(|| None::<String>);
    let network = cms.network();
    let catalog = cms.session.catalog;
    let allowed = |name: &str| catalog.read().iter().any(|op| op.name == name);
    let can_spawn = allowed("actor.spawn");
    let mut plan = move |name: &'static str, key: &str, input: Result<Value, String>| {
        let input = match input {
            Ok(input) => input,
            Err(message) => return error.set(Some(message)),
        };
        let label = describe(name, &input, key);
        error.set(None);
        done.set(None);
        pending.set(true);
        spawn(async move {
            match (cms.session.client)().plan(name, &input).await {
                Ok(plan) => planned.set(Some(Order {
                    name,
                    input,
                    plan,
                    label,
                    open: false,
                })),
                Err(e) => error.set(Some(e.message)),
            }
            pending.set(false);
        });
    };
    let confirm = move |_| {
        let Some(order) = planned() else {
            return;
        };
        error.set(None);
        pending.set(true);
        spawn(async move {
            let client = (cms.session.client)().confirm(&order.plan.digest);
            let answer = client
                .apply::<Value>(order.name, &order.input, order.plan.plan_id, None)
                .await;
            let kept = match answer {
                Ok(_) => {
                    done.set(Some(format!(
                        "Queued {} on the instance. Its log says if the server refuses it.",
                        order.name
                    )));
                    None
                }
                Err(e) => {
                    let (kept, message) = order.failed(&e);
                    error.set(Some(message));
                    kept
                }
            };
            planned.set(kept);
            pending.set(false);
        });
    };
    let t = target();
    let field =
        |id: &'static str, label: &'static str, value: String, set: fn(&mut Target, String)| {
            rsx! {
                TextField { id, label, value, disabled: pending() || planned.read().is_some(),
                    on_edit: move |v: String| set(&mut target.write(), v) }
            }
        };
    rsx! {
        Card { title: "Preview in game",
            tag: rsx! { Tag { label: "Running server", tone: TagTone::Green } },
            p { "Spawn a released rig on any running instance through actor.spawn, then play the timeline's clip. A chosen mob entry appears as a whole mob through mob.spawn, with its health and goals. Use instance.list for the IDs and generation." }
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
            if let Some(order) = planned() {
                Banner { tone: AlertTone::Warning, title: "Confirm {order.name}: {order.label}",
                    body: consequences(&order) }
                div { class: "ui-row",
                    Button { id: "ce-order-confirm", label: "Confirm", variant: ButtonVariant::Primary, disabled: pending(), on_press: confirm }
                    Button { id: "ce-order-cancel", label: "Cancel", variant: ButtonVariant::Ghost, disabled: pending(), on_press: move |_| planned.set(None) }
                }
            } else {
                div { class: "ui-row",
                    Button { label: "Spawn actor", icon: Glyph::Play, variant: ButtonVariant::Primary,
                        disabled: pending() || !can_spawn,
                        on_press: move |_| plan("actor.spawn", "", target.read().spawn(&network)) }
                    Button { label: "Play clip", icon: Glyph::Play, disabled: pending() || clip.is_empty() || !allowed("actor.play"),
                        on_press: {
                            let (clip, network) = (clip.clone(), cms.network());
                            move |_| plan("actor.play", "", target.read().request(&network).map(|mut v| { v["clip"] = json!(clip); v }))
                        } }
                    Button { id: "ce-actor-remove", label: "Remove actor", icon: Glyph::Trash, variant: ButtonVariant::Ghost,
                        disabled: pending() || !allowed("actor.remove"),
                        on_press: { let network = cms.network(); move |_| plan("actor.remove", "", target.read().request(&network)) } }
                }
                if let Some((id, key)) = mob {
                    div { class: "ui-row", role: "group", aria_label: "Mob {key}",
                        if allowed("mob.spawn") {
                            Button { id: "ce-mob-spawn", label: "Spawn {key}", icon: Glyph::Play, variant: ButtonVariant::Primary,
                                disabled: pending(),
                                on_press: { let (id, key, network) = (id.clone(), key.clone(), cms.network());
                                    move |_| plan("mob.spawn", &key, target.read().spawn_mob(&network, &id)) } }
                        }
                        if allowed("mob.clear") {
                            Button { id: "ce-mob-clear", label: "Remove every {key}", icon: Glyph::Trash, variant: ButtonVariant::Ghost,
                                disabled: pending(),
                                on_press: { let (id, key, network) = (id.clone(), key.clone(), cms.network());
                                    move |_| plan("mob.clear", &key, target.read().clear_mob(&network, &id)) } }
                        }
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn order(name: &'static str) -> Order {
        let plan = json!({"plan_id": atoll_types::PlanId::generate(), "digest": "d",
            "expires_at": "2026-12-25T21:00:00Z", "impact": {"changes": null, "resources": [],
            "affected_players": null, "warnings": [], "cost": null, "migration": null,
            "approvals": [], "recovery": []}});
        Order {
            name,
            input: Value::Null,
            plan: serde_json::from_value(plan).unwrap(),
            label: String::new(),
            open: false,
        }
    }

    #[test]
    fn a_confirmation_names_the_instance_once() {
        let mut order = order("mob.clear");
        order.input = json!({"instance_id": "ins_a"});
        order.plan.impact.resources = vec!["ins_a".into(), "other".into()];
        order.plan.impact.changes = json!({"mobs": {"live": 1, "saved": 0}});
        assert_eq!(
            consequences(&order),
            "Last report: 1 in the world, 0 saved. other"
        );
        order.plan.impact.resources.pop();
        order.plan.impact.changes = Value::Null;
        assert_eq!(
            consequences(&order),
            "Review the target instance before confirming."
        );
    }

    #[test]
    fn a_lost_answer_keeps_the_plan_and_a_refusal_drops_it() {
        let gone = ApiError::new(ErrorCode::Unavailable, "API connection unavailable");
        let unreadable = ApiError::new(ErrorCode::Internal, "Unexpected API response.");
        let refusal = ApiError::new(ErrorCode::Conflict, "This instance is not running");

        let (kept, message) = order("mob.spawn").failed(&refusal);
        assert!(kept.is_none());
        assert_eq!(message, "This instance is not running");

        for error in [&gone, &unreadable] {
            let first = order("mob.spawn");
            let id = first.plan.plan_id;
            let (kept, message) = first.failed(error);
            assert!(message.contains(
                ". The mob may have been spawned. Look on the server before you spawn it again."
            ));
            assert!(message.contains("Confirm sends the same order again"));
            let kept = kept.unwrap();
            assert_eq!(kept.plan.plan_id, id);
            // The refusal of the repetition says nothing about the first try.
            let (kept, message) = kept.failed(&refusal);
            assert!(kept.is_none());
            assert!(message.starts_with("This instance is not running. The mob may have"));
            assert!(!message.contains("Confirm sends"));
        }
    }

    #[test]
    fn a_confirmation_names_the_mob_the_place_and_the_server() {
        let input = json!({"instance_id":"i","release":"r","mob":"m","position":[0.5, 64.0, -2.0],
            "actor":3,"rig":"lamp","clip":"nod"});
        for (name, expected) in [
            (
                "mob.spawn",
                "Spawn demo:wolf at 0.5, 64.0, -2.0 from release r on instance i",
            ),
            ("mob.clear", "Remove every demo:wolf on instance i"),
            (
                "actor.spawn",
                "Spawn actor 3 with rig lamp at 0.5, 64.0, -2.0 from release r on instance i",
            ),
            ("actor.play", "Play clip nod on actor 3 on instance i"),
            ("actor.remove", "Remove actor 3 on instance i"),
        ] {
            assert_eq!(describe(name, &input, "demo:wolf"), expected);
        }
    }

    #[test]
    fn a_mob_is_spawned_and_cleared_by_its_own_id_without_an_actor() {
        let target = Target {
            group: " g ".into(),
            instance: "i".into(),
            generation: "3".into(),
            release: "r".into(),
            actor: String::new(),
            position: "0.5, 64, -2".into(),
            ..Target::default()
        };
        assert_eq!(
            target.spawn_mob("n", "m"),
            Ok(
                json!({"network_id":"n","group_id":"g","instance_id":"i","generation":3,
                "release":"r","mob":"m","position":[0.5, 64.0, -2.0]})
            )
        );
        assert_eq!(
            target.clear_mob("n", "m"),
            Ok(json!({"network_id":"n","group_id":"g","instance_id":"i","generation":3,"mob":"m"}))
        );
        let refused = |change: fn(&mut Target)| {
            let mut target = target.clone();
            change(&mut target);
            target.spawn_mob("n", "m").unwrap_err()
        };
        assert!(refused(|t| t.release.clear()).contains("release"));
        assert!(refused(|t| t.position = "1, 2".into()).contains("x, y, z"));
        assert!(refused(|t| t.generation = "new".into()).contains("the generation"));
        assert!(target.request("n").unwrap_err().contains("actor number"));
    }
}
