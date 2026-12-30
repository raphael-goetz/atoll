//! Model and mob workbench: `.bbmodel` import diagnostics, a rig inspector,
//! an animation timeline, the hitboxes and the behavior of a mob entry, and
//! "preview in game" through the actor and mob operations.

use std::collections::BTreeMap;

use atoll_content::{Mob, Rig};
use atoll_types::{ApiError, ErrorCode, Plan};
use atoll_ui::{
    AlertTone, Banner, Button, ButtonVariant, Choice, Glyph, Select, TextField,
    page::{Details, PageHead},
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
            format!("This {what} does not match its built-in type. Open it in Content."),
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
    let model = load_project(cms, rig).await;
    Ok(MobEntry {
        id,
        key: super::names::words(entry["key"].as_str().unwrap_or_default()),
        mob: Shared::new(mob),
        items: Shared::new(items),
        model,
    })
}

pub(super) async fn load_project(cms: Cms, rig: Rig) -> Upload {
    let client = (cms.session.client)();
    let path = rig.model.path.to_string();
    match client.asset_bytes(&rig.model.hash.to_string()).await {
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
    }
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

/// The workbench for uploaded models and published mobs.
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
    let can_search = use_memo(move || cms.can("entry.search"));
    let mut entries = use_resource(move || async move {
        if !can_search() {
            return Ok(Vec::new());
        }
        cms.pages("entry.search", json!({"schema": "atoll.mob"}))
            .await
    });
    let mut chosen = use_resource(move || {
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
    let mut mobs = vec![Choice::new("", "Model only")];
    if let Some(Ok(rows)) = entries.read().as_ref() {
        mobs.extend(rows.iter().filter_map(|row| {
            Some(Choice::new(
                row["id"].as_str()?,
                super::names::words(row["key"].as_str()?),
            ))
        }));
    }
    // A local file wins, to compare it with the one in the library.
    let state = match (upload(), &mob) {
        (Upload::Empty, Some(mob)) => mob.model.clone(),
        (local, _) => local,
    };
    let definition = mob.as_ref().map(|mob| mob.mob.clone());
    rsx! {
        PageHead { title:"Model and mob editor", back:super::back(cms) }
        div { class: "ce-models",
            section { class:"k-stack", aria_label:"Model source",
                Select { id: "ce-mob", label: "Published mob", value: choice(), options: mobs,
                    disabled: pending() || planned.read().is_some(),
                    on_select: move |id: String| {
                        choice.set(id);
                        timeline.set(Timeline::default());
                        selected.set(0);
                    } }
                if let Some(message) = failed {
                    p { class: "ui-field-error", role: "alert", "{message}" }
                    div { class:"ui-row",
                        Button { label:"Try again", on_press:move |_| { entries.restart(); chosen.restart(); } }
                    }
                }
                else if !choice().is_empty() && mob.is_none() { p { class: "ui-loading", aria_busy: "true", "Loading the mob…" } }
                ModelPicker { id: "ce-upload", label: "Blockbench project", upload }
                match &state {
                    Upload::Rejected(_, rejected) => rsx! {
                        Findings { findings: rejected.findings.clone(), summary: rejected.summary.clone() }
                    },
                    Upload::Loaded(_, loaded) => rsx! {
                        Findings { findings: findings(&loaded.0, definition.as_ref()) }
                    },
                    Upload::Reading(..) => rsx! { p { aria_busy: "true", "Importing model…" } },
                    Upload::Empty => rsx! {},
                }
                if let Upload::Loaded(name, loaded) = &upload() {
                    library::AssetUpload { key: "{loaded.0.digest}/{name}", id: "ce-library",
                        label: "Save to the asset library", folder: "models", accept: ".bbmodel",
                        project: (name.clone(), loaded.0.bytes.clone()) }
                }
            }
            if let Some(loaded) = state.loaded() {
                Workbench { key: "{loaded.0.look()}", loaded, mob: definition, selected, timeline }
            } else {
                Placeholder {}
            }
            if let Some(mob) = &mob {
                // Five columns need the width of the page, not of a grid cell.
                Details { label:"Hitboxes and behavior", remember:"content.mob-facts",
                    div { class: "ce-mob-tables",
                        mob::HitboxTable { mob: mob.mob.clone() }
                        mob::Behavior { mob: mob.mob.clone(), items: mob.items.clone() }
                    }
                }
            }
            content::OnDemand { id:"ce-game-preview", label:"Preview in game",
                disabled:pending() || planned.read().is_some(),
                PreviewInGame { clip: timeline.read().clip.clone(),
                    mob: mob.map(|mob| (mob.id, mob.key)), planned, pending }
            }
            if let Some(loaded) = state.loaded() {
                Details { label:"Technical details", remember:"content.model-ids",
                    if let Some(bone) = loaded.0.model().bones.get(selected()).or_else(|| loaded.0.model().bones.last()) {
                        if let Some(id) = &bone.uuid {
                            atoll_ui::page::CopyField { label:"Selected bone UUID", value:id.clone(), compact:true }
                        } else {
                            p { "The selected part has no bone UUID." }
                        }
                    }
                    atoll_ui::page::CopyField { label:"File hash", value:loaded.0.digest.clone(), compact:true }
                }
            }
        }
    }
}

/// Problems of the model, and of the mob that stands on it.
fn findings(loaded: &content::model::Loaded, mob: Option<&Shared<Mob>>) -> Vec<Finding> {
    let mut all = mob.map_or_else(Vec::new, |mob| mob::problems(&mob.0, loaded));
    all.extend(loaded.findings());
    all
}

/// Use the same posed mesh and plan/confirm flow on the entry page. Changing
/// a stat updates the outlines without fetching the model or losing the pose.
#[component]
pub(super) fn EntryModel(
    loaded: Shared<content::model::Loaded>,
    #[props(!optional)] mob: Option<Shared<Mob>>,
    published: Option<(String, String)>,
) -> Element {
    let timeline = use_signal(Timeline::default);
    let selected = use_signal(|| 0usize);
    let planned = use_signal(|| None::<Order>);
    let pending = use_signal(|| false);
    let cms = use_context::<Cms>();
    let can_spawn = content::use_allowed(cms.session.catalog, &["mob.spawn"]);
    let issues = findings(&loaded.0, mob.as_ref());
    rsx! {
        Workbench { loaded, mob, selected, timeline }
        for issue in issues {
            p { class:"ui-field-help", "{issue.message}" }
        }
        if let Some(target) = published && can_spawn() {
            content::OnDemand { id:"ce-game-preview", label:"Spawn it in the game",
                disabled:pending() || planned.read().is_some(),
                PreviewInGame { clip:timeline.read().clip.clone(), mob:Some(target), planned, pending }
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
            if !loaded.0.model().animations.is_empty() {
                TimelineControls { loaded: loaded.clone(), timeline }
            }
            Details { label:"Model details",remember:"content.model-facts",
                p { {[(loaded.0.model().bones.len(), "bone"), (loaded.0.model().animations.len(), "clip"), (loaded.0.images.len(), "texture")]
                    .map(|(n, one)| content::facts::count(n, one)).join(", ")} }
                if loaded.0.model().animations.is_empty() {
                    p { "This model has no animations. The bind pose is shown." }
                }
                ModelFacts { loaded, triangles: rest }
            }
        }
    }
}

/// Keep server names for display and the exact running copy for the request.
#[derive(Clone, PartialEq)]
struct Running {
    name: String,
    group: String,
    instance: String,
    generation: String,
    release: String,
}

async fn targets(cms: Cms, game_names: bool) -> Result<(Vec<Running>, Vec<Choice>), ApiError> {
    let servers =
        content::servers::Directory::load(cms.session, cms.network, false, game_names).await?;
    let running = servers
        .running
        .into_iter()
        .filter_map(|(name, row)| {
            Some(Running {
                name,
                group: row["group_id"].as_str()?.into(),
                instance: row["id"].as_str()?.into(),
                generation: row["generation"].as_u64()?.to_string(),
                release: row["runtime"]["release"].as_str()?.into(),
            })
        })
        .collect();
    let rigs = cms
        .pages("entry.search", json!({"schema":"atoll.rig"}))
        .await?;
    let choices = rigs
        .iter()
        .filter_map(|row| {
            Some(Choice::new(
                row["id"].as_str()?,
                super::names::words(row["key"].as_str()?),
            ))
        })
        .collect();
    Ok((running, choices))
}

fn consequences(order: &Order) -> Vec<String> {
    let mut sentences = vec![order.label.clone()];
    let mobs = &order.plan.impact.changes["mobs"];
    if let (Some(live), Some(saved)) = (mobs["live"].as_u64(), mobs["saved"].as_u64()) {
        sentences.push(format!(
            "The server last reported {live} in the world and {saved} saved."
        ));
    }
    sentences
}

fn verb(name: &str) -> &'static str {
    match name {
        "mob.spawn" => "Spawn mob",
        "mob.clear" => "Remove all of this mob",
        "actor.spawn" => "Spawn actor",
        "actor.play" => "Play clip",
        _ => "Remove actor",
    }
}

fn describe(name: &str, input: &Value, key: &str) -> String {
    let place = || {
        input["position"]
            .as_array()
            .into_iter()
            .flatten()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let actor = &input["actor"];
    match name {
        "mob.spawn" => format!("Spawn {key} at {}.", place()),
        "mob.clear" => format!("Remove every {key} from this server."),
        "actor.spawn" => format!("Spawn actor {actor} at {}.", place()),
        "actor.play" => format!(
            "Play {} on actor {actor}.",
            input["clip"].as_str().unwrap_or_default()
        ),
        _ => format!("Remove actor {actor} from this server."),
    }
}

/// A plan that waits for its confirmation.
#[derive(Clone)]
struct Order {
    name: &'static str,
    input: Value,
    plan: Plan,
    /// What it does, from the planned input.
    label: String,
    server: String,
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
    let can_spawn = content::use_allowed(cms.session.catalog, &["actor.spawn"])();
    let can_play = content::use_allowed(cms.session.catalog, &["actor.play"])();
    let can_remove = content::use_allowed(cms.session.catalog, &["actor.remove"])();
    let spawn_mob = content::use_allowed(cms.session.catalog, &["mob.spawn"])();
    let clear_mob = content::use_allowed(cms.session.catalog, &["mob.clear"])();
    let can_list = content::use_allowed(
        cms.session.catalog,
        &["group.list", "instance.list", "kraken.entry.search"],
    );
    let game_names = content::use_allowed(cms.session.catalog, &["game.get"]);
    let (result, mut listing) = content::use_check(move || async move {
        if can_list() {
            targets(cms, game_names()).await
        } else {
            Ok((Vec::new(), Vec::new()))
        }
    });
    let snapshot = result.read();
    let (servers, rigs) = snapshot.value.clone().unwrap_or_default();
    let stale = snapshot.stale_since();
    let rechecking = stale.is_some()
        || (snapshot.value.is_some() && listing.state().cloned() == UseResourceState::Pending);
    let t = target();
    let selected = servers.iter().find(|row| {
        row.instance == t.instance
            && row.group == t.group
            && row.generation == t.generation
            && row.release == t.release
    });
    let server = selected.map_or_else(|| "Manually selected server".to_owned(), |s| s.name.clone());
    let current = selected.map(|s| s.instance.clone()).unwrap_or_default();
    let locked = pending() || planned.read().is_some();
    let prepare = use_callback(
        move |(name, key, input): (&'static str, String, Result<Value, String>)| {
            if rechecking || *pending.peek() || planned.peek().is_some() || !cms.connected() {
                return;
            }
            let input = match input {
                Ok(input) => input,
                Err(message) => return error.set(Some(message)),
            };
            let label = describe(name, &input, &key);
            let server = server.clone();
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
                        server,
                        open: false,
                    })),
                    Err(e) => error.set(Some(e.message)),
                }
                pending.set(false);
            });
        },
    );
    let plan =
        move |name: &'static str, key: &str, input| prepare.call((name, key.to_owned(), input));
    let confirm = move |reviewed: Plan| {
        let Some(order) = planned() else {
            return;
        };
        if pending()
            || !cms.connected()
            || reviewed.plan_id != order.plan.plan_id
            || reviewed.digest != order.plan.digest
        {
            return;
        }
        error.set(None);
        pending.set(true);
        spawn(async move {
            let client = (cms.session.client)().confirm(&order.plan.digest);
            let answer = client
                .apply::<Value>(order.name, &order.input, order.plan.plan_id, None)
                .await;
            let kept = match answer {
                Ok(_) => {
                    done.set(Some(
                        "Request sent. Check the server log for the result.".into(),
                    ));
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
    let field =
        |id: &'static str, label: &'static str, value: String, set: fn(&mut Target, String)| {
            rsx! {
                TextField { id, label, value, disabled: pending() || planned.read().is_some(),
                    on_edit: move |v: String| set(&mut target.write(), v) }
            }
        };
    rsx! {
        section { class:"k-stack", aria_label:"Preview in game",
            p { "Actors play clips. Mobs follow their own behavior." }
            if mob.is_some() {
                p { class:"ui-field-help", "Servers may still use an earlier version." }
            }
            if let Some(at)=stale {
                crate::live::RefreshNotice {last_success:at,on_retry:move |_|listing.restart()}
            } else if let Some(error) = &snapshot.error {
                p { role:"alert", class:"ui-field-error", "{error.message}" }
            }
            if can_list() {
                div { class:"ce-target",
                    if !servers.is_empty() {
                        Select { id:"ce-server-kind",label:"Server",value:current,disabled:locked,
                            options:std::iter::once(Choice::new("","Choose a server")).chain(servers.iter().map(|s|Choice::new(s.instance.clone(),s.name.clone()))).collect::<Vec<_>>(),
                            on_select:move |id:String| {
                                let mut t = target.write();
                                if let Some(server) = servers.iter().find(|s| s.instance==id) {
                                    t.group.clone_from(&server.group);
                                    t.instance.clone_from(&server.instance);
                                    t.generation.clone_from(&server.generation);
                                    t.release.clone_from(&server.release);
                                } else {
                                    t.group.clear();
                                    t.instance.clear();
                                    t.release.clear();
                                }
                            }
                        }
                    } else if snapshot.value.is_none() && snapshot.error.is_none() {
                        p { role:"status", "Looking for servers…" }
                    } else if snapshot.value.is_some() {
                        p { "No running server has loaded a content version." }
                    }
                    if !rigs.is_empty() {
                        Select { id:"ce-rig-kind",label:"Published model",value:t.rig.clone(),disabled:locked,
                            options:std::iter::once(Choice::new("","Choose a model")).chain(rigs).collect::<Vec<_>>(),
                            on_select:move |id:String|target.write().rig=id }
                    }
                }
                if stale.is_none() {
                    div { class:"ui-row",
                        Button { label:"Check servers again",icon:Glyph::Retry,disabled:locked || listing.state().cloned() == UseResourceState::Pending,on_press:move |_|listing.restart() }
                    }
                }
            }
            div { class: "ce-target",
                {field("ce-actor", "Actor number", t.actor.clone(), |t, v| t.actor = v)}
                {field("ce-position", "Position (x, y, z)", t.position.clone(), |t, v| t.position = v)}
            }
            if !can_spawn {
                p { class: "ui-field-help", "You need access to the server console to spawn an actor." }
            }
            if let Some(message) = error() { p { class: "ui-field-error", role: "alert", "{message}" } }
            if let Some(message) = done() { p { role: "status", "{message}" } }
            if let Some(order) = planned() {
                crate::confirm::Confirm {
                    key:"{order.plan.plan_id}", plan:order.plan.clone(), action:verb(order.name),
                    scope:atoll_ui::Scope {
                        network:cms.network(),
                        environment:"In game".into(), target:order.server.clone()
                    },
                    sentences:{
                        let mut lines = consequences(&order);
                        if let Some(message)=error(){ lines.push(message); }
                        lines
                    },
                    connected:cms.connected(),
                    destructive:matches!(order.name,"mob.clear"|"actor.remove"),
                    pending:pending().then(||"Sending…".to_owned()),
                    on_confirm:confirm, on_cancel:move |_|planned.set(None)
                }
            } else {
                div { class: "ui-row",
                    Button { label: "Spawn actor", icon: Glyph::Play,
                        disabled: pending() || rechecking || !can_spawn,
                        on_press: move |_| plan("actor.spawn", "", target.read().spawn(&network)) }
                    Button { label: "Play clip", icon: Glyph::Play, disabled: pending() || rechecking || clip.is_empty() || !can_play,
                        on_press: {
                            let (clip, network) = (clip.clone(), cms.network());
                            move |_| plan("actor.play", "", target.read().request(&network).map(|mut v| { v["clip"] = json!(clip); v }))
                        } }
                    Button { id: "ce-actor-remove", label: "Remove actor", icon: Glyph::Trash, variant: ButtonVariant::Ghost,
                        disabled: pending() || rechecking || !can_remove,
                        on_press: { let network = cms.network(); move |_| plan("actor.remove", "", target.read().request(&network)) } }
                }
                if let Some((id, key)) = mob {
                    div { class: "ui-row", role: "group", aria_label: "Mob {key}",
                        if spawn_mob {
                            Button { id: "ce-mob-spawn", label: "Spawn {key}", icon: Glyph::Play,
                                disabled: pending() || rechecking,
                                on_press: { let (id, key, network) = (id.clone(), key.clone(), cms.network());
                                    move |_| plan("mob.spawn", &key, target.read().spawn_mob(&network, &id)) } }
                        }
                        if clear_mob {
                            Button { id: "ce-mob-clear", label: "Remove every {key}", icon: Glyph::Trash, variant: ButtonVariant::Ghost,
                                disabled: pending() || rechecking,
                                on_press: { let (id, key, network) = (id.clone(), key.clone(), cms.network());
                                    move |_| plan("mob.clear", &key, target.read().clear_mob(&network, &id)) } }
                        }
                    }
                }
            }
            Details { label:"Enter IDs manually", remember:"content.preview-server",
                div { class: "ce-target",
                    {field("ce-group", "Group ID", t.group.clone(), |t, v| t.group = v)}
                    {field("ce-instance", "Instance ID", t.instance.clone(), |t, v| t.instance = v)}
                    {field("ce-generation", "Generation", t.generation.clone(), |t, v| t.generation = v)}
                    {field("ce-release", "Release ID", t.release.clone(), |t, v| t.release = v)}
                    {field("ce-rig-id", "Rig content ID", t.rig.clone(), |t, v| t.rig = v)}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn save_the_previewed_project_to_the_library_without_choosing_it_again() {
        use crate::route_tests::{interact, sample_network, serve_raw, settle};
        use atoll_api::Limits;
        use atoll_store::Store;
        use atoll_types::Scope;
        use dioxus_history::{History, MemoryHistory};
        use std::rc::Rc;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (client, server, _, _) = serve_raw(
            &store,
            Limits {
                requests_per_minute: 2000,
                ..Limits::default()
            },
        )
        .await;
        let network = sample_network(&client, &store).await;
        let staff = client.clone().with_scope(Scope::Network(network));
        let path = crate::kraken::View::Models
            .route(Some(network), "dev")
            .to_string();
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(crate::App)
            .with_root_context(history)
            .with_root_context(client);
        dom.rebuild_in_place();
        settle(&mut dom, "the model picker", |html| {
            html.contains("Load generated sample")
        })
        .await;
        interact(&mut dom, "ce-model-sample", None);
        let preview = settle(&mut dom, "a project ready to save", |html| {
            html.contains("Save to library")
                && html.contains("custom:models/sample-lantern.bbmodel")
        })
        .await;
        assert!(!preview.contains("Saved to the asset library."));
        let destination = "harbor:models/blue-lantern.bbmodel";
        interact(&mut dom, "ce-library-path", Some(destination));
        interact(&mut dom, "ce-library-save", None);
        settle(
            &mut dom,
            "the stored project and its file details",
            |html| {
                html.contains("Saved to the asset library.")
                    && html.contains("File details")
                    && html.contains(destination)
            },
        )
        .await;
        let models = library::list(&staff, &["blockbench"]).await.unwrap();
        assert!(models.iter().any(|m| m.path == destination));
        server.abort();
    }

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
            server: "Hub 1".into(),
            open: false,
        }
    }

    #[test]
    fn a_confirmation_names_the_impact_and_leaves_ids_in_the_plan() {
        let mut order = order("mob.clear");
        order.input = json!({"instance_id": "ins_a"});
        order.plan.impact.resources = vec!["ins_a".into(), "other".into()];
        order.plan.impact.changes = json!({"mobs": {"live": 1, "saved": 0}});
        order.label = "Remove every Wolf from this server.".into();
        assert_eq!(
            consequences(&order),
            [
                "Remove every Wolf from this server.",
                "The server last reported 1 in the world and 0 saved."
            ]
        );
        order.plan.impact.resources.pop();
        order.plan.impact.changes = Value::Null;
        assert_eq!(
            consequences(&order),
            ["Remove every Wolf from this server."]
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
            ("mob.spawn", "Spawn Wolf at 0.5, 64.0, -2.0."),
            ("mob.clear", "Remove every Wolf from this server."),
            ("actor.spawn", "Spawn actor 3 at 0.5, 64.0, -2.0."),
            ("actor.play", "Play nod on actor 3."),
            ("actor.remove", "Remove actor 3 from this server."),
        ] {
            assert_eq!(describe(name, &input, "Wolf"), expected);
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
