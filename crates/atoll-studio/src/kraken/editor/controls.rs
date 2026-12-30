//! The questions that every editor asks, each with one control: a text, a
//! thing to choose, what a click does, where something stands, how much.
//! A control reads and writes one place of the document, named by its path.

pub(super) mod action;
pub(super) mod amount;
pub(super) mod list;
pub(in crate::kraken) mod picker;
pub(in crate::kraken) mod place;
pub(super) mod text;

use std::collections::{BTreeMap, BTreeSet};

use atoll_types::ApiError;
use atoll_ui::Choice;
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    fields::{Definition, Form},
    references::{SETTINGS, families},
    settle,
};
use crate::kraken::Cms;

pub(super) use action::ActionField;
pub(super) use amount::{Amount, Step, YesNo};
pub(super) use list::Rows;
pub(super) use place::PlaceList;
pub(super) use text::{Languages, TextBox};

/// The language whose texts the page shows. Empty is the entry's own first.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Language(pub Signal<String>);

/// The draft that holds unsaved references, or nothing yet.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Changes(pub Signal<String>);

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Server {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub template: String,
    pub revision: u64,
}

/// Where players can go and where things can stand.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct World {
    pub servers: Vec<Server>,
    pub maps: Vec<Choice>,
    /// The same branch that the map picker opens.
    pub revisions: BTreeMap<String, String>,
    /// ID, whether players have it now, and the routes with their servers.
    pub settings: Vec<(String, bool, Value)>,
}

impl World {
    pub(super) fn server(&self, id: &str) -> Option<&Server> {
        self.servers.iter().find(|server| server.id == id)
    }

    /// The server behind the two fields of an action or a count.
    pub(super) fn behind<'a>(&'a self, target: &'a Value) -> Option<&'a str> {
        settle::wished_server(&target["network"]).or_else(|| {
            let route = target["route"].as_str()?;
            self.settings
                .iter()
                .filter(|(id, _, _)| target["network"] == id.as_str())
                .find_map(|(_, _, payload)| payload["routes"][route].as_str())
        })
    }

    pub(super) fn place(&self, place: &Value) -> Option<String> {
        match place["kind"].as_str()? {
            "template" => self
                .servers
                .iter()
                .find(|server| place["template"] == server.template.as_str())
                .map(|server| server.name.clone()),
            _ => self
                .maps
                .iter()
                .find(|map| place["map"] == map.id.as_str())
                .map(|map| map.label.clone()),
        }
    }
}

/// `None` while it loads. A page works without it and says what is missing.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Atlas {
    world: Resource<Result<World, ApiError>>,
    /// Routes that a save of this page made.
    made: Signal<Vec<(String, bool, Value)>>,
}

impl Atlas {
    pub(super) fn read(self) -> World {
        let mut world = match self.world.read().as_ref() {
            Some(Ok(world)) => world.clone(),
            _ => World::default(),
        };
        world.settings.extend(self.made.read().iter().cloned());
        world
    }

    pub(super) fn learn(mut self, network: &str, route: &str, group: &str) {
        self.made
            .write()
            .push((network.to_owned(), true, json!({"routes":{(route):group}})));
    }

    pub(super) fn loading(self) -> bool {
        self.world.read().is_none()
    }
}

/// Names of servers and maps for the kinds that lead or stand somewhere.
fn use_atlas(schema: String, changes: Signal<String>) -> Atlas {
    let cms = use_context::<Cms>();
    let world = use_resource(move || {
        let schema = schema.clone();
        let draft = changes();
        async move {
            let wanted = families(&schema).contains(&SETTINGS)
                || matches!(schema.as_str(), "atoll.sound_emitter" | SETTINGS);
            if !wanted {
                return Ok(World::default());
            }
            load(cms, &schema, draft).await
        }
    });
    let made = use_signal(Vec::new);
    let atlas = Atlas { world, made };
    use_context_provider(|| atlas);
    atlas
}

async fn load(cms: Cms, schema: &str, draft: String) -> Result<World, ApiError> {
    let can = |name: &str| cms.session.catalog.peek().iter().any(|op| op.name == name);
    let client = (cms.session.client)();
    let mut world = World::default();
    if can("group.list") {
        world.servers = servers(cms).await?;
    }
    if can("map.list") {
        world.maps =
            crate::control::list::<Value>(&client, "map.list", json!({"include_archived":false}))
                .await?
                .into_iter()
                .filter_map(|map| {
                    let id = map["id"].as_str()?;
                    if let Some(branches) = map["branches"].as_object()
                        && let Some(head) = branches
                            .get("main")
                            .or_else(|| branches.values().next())
                            .and_then(Value::as_str)
                    {
                        world.revisions.insert(id.to_owned(), head.to_owned());
                    }
                    Some(Choice::new(id, map["name"].as_str()?))
                })
                .collect();
        world.maps.sort_by(|a, b| a.label.cmp(&b.label));
    }
    if families(schema).contains(&SETTINGS) {
        world.settings = settle::settings(cms, &draft).await?;
    }
    Ok(world)
}

/// Servers of this environment that a player can be sent to.
async fn servers(cms: Cms) -> Result<Vec<Server>, ApiError> {
    let client = (cms.session.client)();
    let groups =
        crate::control::list::<Value>(&client, "group.list", json!({"network_id":cms.network}))
            .await?;
    let environment = cms.environment();
    let groups = groups
        .iter()
        .filter(|group| {
            group["environment"] == environment
                && !matches!(
                    group["kind"].as_str(),
                    Some("proxy" | "limbo" | "build" | "development" | "dev")
                )
        })
        .collect::<Vec<_>>();
    let names = if cms
        .session
        .catalog
        .peek()
        .iter()
        .any(|op| op.name == "game.get")
    {
        crate::words::ServerNames::load(&client, groups.iter().filter_map(|g| g["name"].as_str()))
            .await?
    } else {
        crate::words::ServerNames::default()
    };
    let lobbies = groups.iter().filter(|g| g["kind"] == "lobby").count();
    let mut servers = groups
        .into_iter()
        .filter_map(|group| {
            let id = group["id"].as_str()?;
            let raw = group["name"].as_str()?;
            let kind = group["kind"].as_str().unwrap_or_default();
            let name = match id.parse().map(|id| names.server(id, raw)) {
                Ok(name) if name != raw => name.to_owned(),
                _ if kind == "lobby" && lobbies == 1 => "Lobby".into(),
                _ => crate::kraken::names::words(raw),
            };
            Some(Server {
                id: id.into(),
                name,
                kind: kind.into(),
                template: group["template_id"].as_str()?.into(),
                revision: group["revision"].as_u64().unwrap_or_default(),
            })
        })
        .collect::<Vec<_>>();
    servers.sort_by(|a, b| {
        (a.kind != "lobby", &a.name, &a.id).cmp(&(b.kind != "lobby", &b.name, &b.id))
    });
    Ok(servers)
}

/// One name and picture per entry, read once for the page.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Face {
    pub title: String,
    pub schema: String,
    pub picture: Option<Value>,
    pub payload: Value,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Faces(
    pub Signal<BTreeMap<String, Face>>,
    // Failed reads may use the key. An outstanding read has no name yet.
    pub Signal<BTreeSet<String>>,
);

impl Faces {
    pub(super) fn pending(self, id: &str) -> bool {
        id.starts_with("cnt_") && !self.0.read().contains_key(id) && !self.1.read().contains(id)
    }

    /// Read the entries that nobody read yet. One that cannot be read keeps
    /// the name that its key gives it.
    pub(super) async fn load(mut self, cms: Cms, def: &Definition, draft: &str, ids: Vec<String>) {
        use futures_util::{StreamExt, stream};
        let mut known = self.0;
        let missing = ids
            .into_iter()
            .filter(|id| !known.peek().contains_key(id))
            .map(|id| {
                let staged = def.staged.contains(&id);
                async move {
                    let entry = if staged {
                        cms.read("draft.entry", json!({"draft_id":draft,"id":id}))
                            .await
                    } else {
                        cms.read("entry.get", json!({"id":id})).await
                    };
                    (id, entry)
                }
            })
            .collect::<Vec<_>>();
        let mut reads = stream::iter(missing).buffer_unordered(4);
        while let Some((id, entry)) = reads.next().await {
            if let Ok(mut entry) = entry {
                let schema = super::text(&entry["schema"]);
                let title = crate::kraken::title(&super::text(&entry["key"]), &entry["payload"]);
                let payload = entry["payload"].take();
                let face = Face {
                    title,
                    picture: crate::kraken::picture::card(&schema, payload.clone()),
                    schema,
                    payload,
                };
                known.write().insert(id, face);
            } else {
                self.1.write().insert(id);
            }
        }
    }
}

/// Provide what the controls share. Call once per open editor.
pub(super) fn use_shared(schema: &str, draft: &str) -> Atlas {
    let language = use_signal(String::new);
    use_context_provider(|| Language(language));
    let faces = use_signal(BTreeMap::new);
    use_context_provider(|| Faces(faces, Signal::new(BTreeSet::new())));
    let mut changes = use_signal(|| draft.to_owned());
    use_effect(use_reactive((&draft.to_owned(),), move |(draft,)| {
        if *changes.peek() != draft {
            changes.set(draft);
        }
    }));
    use_context_provider(|| Changes(changes));
    use_atlas(schema.to_owned(), changes)
}

/// The value at a place of the document.
pub(super) fn at(form: &Form, path: &str) -> Value {
    form.body
        .read()
        .payload
        .pointer(path)
        .cloned()
        .unwrap_or_default()
}

/// The first problem at a place or below it, for a control that shows several
/// fields as one.
pub(super) fn problem(form: &Form, path: &str) -> Option<String> {
    form.errors
        .iter()
        .find(|(at, _)| {
            at.strip_prefix(path)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .map(|(_, words)| words.clone())
}

#[component]
pub(super) fn Problem(form: Form, path: String) -> Element {
    match problem(&form, &path) {
        Some(words) => rsx! { p { class:"ui-field-error", "{words}" } },
        None => rsx! {},
    }
}

/// What a person rarely needs, in groups with plain names. It opens by itself
/// when something in it needs attention.
#[component]
pub(super) fn MoreOptions(form: Form, paths: Vec<String>, children: Element) -> Element {
    let wrong = paths.iter().any(|path| problem(&form, path).is_some());
    rsx! {
        details { class:"ui-disclosure", open:wrong,
            summary { id:"kr-more", "More options" }
            div { class:"k-stack", {children} }
        }
    }
}

/// A named group under "More options".
#[component]
pub(super) fn Group(title: String, children: Element) -> Element {
    rsx! {
        section { class:"k-stack ce-group", aria_label:"{title}",
            h4 { "{title}" }
            {children}
        }
    }
}
