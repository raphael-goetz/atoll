//! What happens when a player clicks something. One question, the same in a
//! menu, on an NPC, in a talk, on a hologram and on furniture.

use std::collections::BTreeMap;

use atoll_ui::{
    Button, ButtonVariant, Choice, ControlSize, SearchField, Select, Switch, TextField, TextKind,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Atlas, Faces, World, at, picker::EntryPicker, picker::use_names, problem};
use crate::{
    kraken::{
        Cms,
        editor::{
            child,
            fields::{Definition, Form},
            settle,
        },
    },
    parts::Word,
};

/// Kinds of the type, in the order people need them.
const KINDS: &[(&str, &str)] = &[
    ("transfer", "Go to a game or a server"),
    ("open_menu", "Open a menu"),
    ("give_kit", "Give a kit"),
    ("interact", "Use something from a part"),
    ("run_operation", "Run a task on the network"),
    ("emit_event", "Tell the game"),
    ("give_reward", "Give a reward"),
];

/// The field that holds the entry, and its family.
const ENTRIES: &[(&str, &str, &str, &str)] = &[
    ("open_menu", "menu", "atoll.menu", "Which menu"),
    ("give_kit", "kit", "atoll.kit", "Which kit"),
    ("give_reward", "reward", "atoll.reward", "Which reward"),
    ("emit_event", "game", "atoll.game", "Which game"),
];

/// A first version of an action. What is still to choose is empty. `parts`
/// are the kinds of content that parts bring.
fn first(kind: &str, world: &World, parts: &[String]) -> Value {
    match kind {
        "transfer" => {
            let mut action = json!({"kind":kind,"network":"","route":""});
            // With one place to go there is nothing to choose.
            if let [only] = world.servers.as_slice() {
                for (field, value) in settle::server(&only.id) {
                    action[field] = value;
                }
            }
            action
        }
        "run_operation" => json!({"kind":kind,"operation":"","parameters":{}}),
        "emit_event" => json!({"kind":kind,"game":"","event":""}),
        "interact" => {
            // With one kind of entry there is nothing to choose either.
            let family = match parts {
                [only] => only.as_str(),
                _ => "",
            };
            json!({"kind":kind,"family":family,"entry":"","action":"","place":null})
        }
        _ => match ENTRIES.iter().find(|row| row.0 == kind) {
            Some((_, field, _, _)) => json!({"kind":kind,(*field):""}),
            None => Value::Null,
        },
    }
}

/// The choice that stands for a word of a part.
fn choice(word: &Word) -> String {
    format!("word:{}:{}", word.entry, word.word)
}

/// The word that this action sends, if an installed part knows it.
fn declared<'a>(words: &'a [Word], action: &Value) -> Option<&'a Word> {
    words.iter().find(|word| {
        action["kind"] == "interact"
            && action["family"] == word.entry.as_str()
            && action["action"] == word.word.as_str()
    })
}

/// The click that sends a word. Another word for the same kind of entry
/// keeps the entry, such as the quest that somebody offers.
fn click(word: &Word, before: &Value) -> Value {
    let same = before["family"] == word.entry.as_str();
    let kept = |field: &str, empty| {
        if same { before[field].clone() } else { empty }
    };
    json!({"kind":"interact","family":word.entry,"action":word.word,
        "entry":kept("entry",json!("")),"place":kept("place",Value::Null)})
}

/// One line that says what an action does: "opens the menu Shop".
pub(in crate::kraken::editor) fn sentence(form: &Form, action: &Value) -> String {
    let world = consume_context::<Atlas>().read();
    let entry = |field: &str, family: &str| {
        action[field]
            .as_str()
            .filter(|id| !id.is_empty())
            .and_then(|id| super::picker::name_of(form, family, id))
    };
    match action["kind"].as_str() {
        Some("transfer") => world
            .behind(action)
            .and_then(|id| world.server(id))
            .map_or_else(
                || "goes somewhere".into(),
                |server| format!("goes to {}", server.name),
            ),
        Some("open_menu") => entry("menu", "atoll.menu").map_or_else(
            || "opens a menu".into(),
            |name| format!("opens the menu {name}"),
        ),
        Some("give_kit") => entry("kit", "atoll.kit").map_or_else(
            || "gives a kit".into(),
            |name| format!("gives the kit {name}"),
        ),
        Some("give_reward") => "gives a reward".into(),
        Some("interact") => {
            let name = entry("entry", action["family"].as_str().unwrap_or_default());
            let words = crate::parts::words();
            match (declared(&words, action), name) {
                (Some(word), Some(name)) => format!("“{}” with {name}", word.label),
                (Some(word), None) => format!("“{}”", word.label),
                (None, Some(name)) => format!("uses {name}"),
                (None, None) => "uses something from a part".into(),
            }
        }
        Some("run_operation") => "runs a task".into(),
        Some("emit_event") => "tells the game".into(),
        _ => "does nothing".into(),
    }
}

/// `path` leads to an action or to null.
#[component]
pub(in crate::kraken::editor) fn ActionField(
    form: Form,
    path: String,
    label: String,
    /// What "nothing" means here, such as "They talk". Leave it out where
    /// something has to happen.
    nothing: Option<String>,
    /// More choices of the same question. `on_kind` has to know them.
    #[props(default)]
    others: Vec<Choice>,
    /// The one of them that holds now.
    other: Option<String>,
    /// Gets every choice first. True means that it wrote the change itself.
    on_kind: Option<Callback<(String, Value), bool>>,
) -> Element {
    let mut body = form.body;
    let atlas = use_context::<Atlas>();
    let world = atlas.read();
    let action = at(&form, &path);
    let kind = action["kind"].as_str().unwrap_or_default().to_owned();
    let id = form.id(&path);
    let parts = from_parts(&form.def);
    let words = crate::parts::words();
    let word = declared(&words, &action).cloned();
    let mut options = Vec::new();
    match nothing {
        Some(words) => options.push(Choice::new("nothing", words)),
        None if kind.is_empty() && other.is_none() => {
            options.push(Choice::new("nothing", "Choose what it does"));
        }
        None => {}
    }
    options.extend(others.iter().cloned());
    for (key, name) in KINDS {
        if *key != "interact" {
            options.push(Choice::new(*key, *name));
            continue;
        }
        options.extend(
            words
                .iter()
                .map(|word| Choice::new(choice(word), &word.label)),
        );
        // A word that no part declares can still be written by hand.
        if !parts.is_empty() || kind == "interact" {
            let other = "Something else from a part";
            options.push(Choice::new(
                *key,
                if words.is_empty() { *name } else { other },
            ));
        }
    }
    // A newer host can have more kinds. Keep such an action as it is.
    let unknown = !kind.is_empty() && !KINDS.iter().any(|(key, _)| *key == kind);
    if unknown {
        options.push(Choice::new(&kind, crate::kraken::names::words(&kind)));
    }
    let selected = other.filter(|_| kind.is_empty()).unwrap_or_else(|| {
        if let Some(word) = &word {
            choice(word)
        } else if kind.is_empty() {
            "nothing".into()
        } else {
            kind.clone()
        }
    });
    rsx! {
        div { class:"kr-stack ce-action",
            Select { id:"{id}-kind", label, value:selected, options,
                on_select:{
                    let (path,world,parts,before) = (path.clone(),world.clone(),parts.clone(),action.clone());
                    move |chosen:String| {
                        let word = words.iter().find(|word|choice(word)==chosen);
                        let next = word.map_or_else(||first(&chosen,&world,&parts),|word|click(word,&before));
                        if on_kind.is_some_and(|on_kind|on_kind.call((chosen.clone(),next.clone()))) {
                            return;
                        }
                        if word.is_some() || chosen == "nothing" || KINDS.iter().any(|(key,_)|*key==chosen) {
                            body.write().set(&path,next);
                        }
                    }
                } }
            match kind.as_str() {
                "" => rsx! {},
                "transfer" => rsx! { ServerField { form:form.clone(), path:path.clone(), label:"Where to" } },
                "run_operation" => rsx! { Task { form:form.clone(), path:path.clone() } },
                "interact" => rsx! { Interact { form:form.clone(), path:path.clone(), known:word.is_some() } },
                _ => rsx! {
                    if let Some((_,field,family,question)) = ENTRIES.iter().find(|row|row.0==kind) {
                        EntryPicker { form:form.clone(), path:child(&path,field), family:*family, label:*question }
                    }
                    if kind == "emit_event" { Event { form:form.clone(), path:path.clone() } }
                    if kind == "give_reward" {
                        p { class:"ui-field-help", "Each player gets this reward once. Only currency is paid out so far. A reward that also holds items, permissions or cosmetics gives nothing." }
                    }
                    if unknown { p { class:"ui-field-help", "This action is newer than Studio. It stays as it is." } }
                },
            }
        }
    }
}

/// Kinds of content that parts bring to this network.
fn from_parts(def: &Definition) -> Vec<String> {
    let mut kinds = def.targets.keys().cloned().collect::<Vec<_>>();
    kinds.retain(|family| !family.starts_with("atoll."));
    kinds
}

/// Entries of parts that this one refers to, with their kinds. A figure can
/// confirm a place only if the entry in question has it.
fn places(def: &Definition, entry: &Value) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![entry];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(rows) => pending.extend(rows),
            Value::Object(fields) => pending.extend(fields.values()),
            Value::String(id) if id.starts_with("cnt_") => {
                let kind = from_parts(def).into_iter().find(|family| {
                    def.targets
                        .get(family)
                        .is_some_and(|rows| rows.iter().any(|row| row.id == *id))
                });
                found.extend(kind.map(|kind| (id.clone(), kind)));
            }
            _ => {}
        }
    }
    found
}

/// Something that a part provides, such as a quest that somebody offers. With
/// a `known` word only the entry is still to choose.
#[component]
fn Interact(form: Form, path: String, known: bool) -> Element {
    let mut body = form.body;
    let faces = use_context::<Faces>().0;
    let action = at(&form, &path);
    let field = |name: &str| super::super::text(&action[name]);
    let (family, entry, place) = (field("family"), field("entry"), field("place"));
    let spots = faces
        .read()
        .get(&entry)
        .map(|face| places(&form.def, &face.payload))
        .unwrap_or_default();
    use_names(
        &form,
        std::iter::once(&entry)
            .chain(spots.keys())
            .cloned()
            .collect(),
    );
    let mut kinds = from_parts(&form.def);
    if !kinds.contains(&family) {
        kinds.insert(0, family.clone());
    }
    let kinds = kinds
        .iter()
        .map(|kind| {
            let words = if kind.is_empty() {
                "Choose what it is".to_owned()
            } else {
                crate::kraken::kind_name(kind)
            };
            Choice::new(kind, words)
        })
        .collect::<Vec<_>>();
    let mut options = spots
        .iter()
        .map(|(id, kind)| {
            let name = super::picker::name_of(&form, kind, id);
            Choice::new(id, name.unwrap_or_else(|| "A place".into()))
        })
        .collect::<Vec<_>>();
    options.sort_by(|a, b| a.label.cmp(&b.label));
    if !place.is_empty() && !spots.contains_key(&place) {
        options.insert(0, Choice::new(&place, "A place that is not here"));
    }
    // Menus open anywhere and furniture stands anywhere. Only a figure knows
    // the place at which a player clicked it.
    let figure = matches!(form.def.id(), "atoll.npc" | "atoll.hologram");
    let offered = !place.is_empty() || (figure && !options.is_empty());
    options.insert(0, Choice::new("", "Anywhere"));
    let (at_action, at_place) = (child(&path, "action"), child(&path, "place"));
    // Another entry has other places. Keep both changes in one step.
    let choose = {
        let (path, action) = (path.clone(), action.clone());
        use_callback(move |(family, entry): (String, String)| {
            let mut next = action.clone();
            next["family"] = Value::String(family);
            next["entry"] = Value::String(entry);
            next["place"] = Value::Null;
            body.write().set(&path, next);
        })
    };
    let unknown = family.is_empty();
    let question = if known {
        format!("Which {}", crate::kraken::kind_name(&family))
    } else {
        "Which one".into()
    };
    rsx! {
        if !known && (unknown || kinds.len() > 1) {
            Select { id:form.id(&child(&path,"family")), label:"What it is", value:family.clone(), options:kinds,
                error:unknown.then(||problem(&form,&path)).flatten(),
                on_select:move |kind:String| choose.call((kind,String::new())) }
        }
        if !unknown {
            EntryPicker { form:form.clone(), path:child(&path,"entry"), family:family.clone(), label:question,
                on_select:move |entry:String| choose.call((family.clone(),entry)) }
            if !known {
                TextField { id:form.id(&at_action), label:"What the player does with it", value:field("action"),
                    hint:"Write a word that the part listens for, such as accept.", error:problem(&form,&at_action),
                    on_edit:move |word:String| body.write().set(&at_action,Value::String(word)) }
            }
            if offered {
                Select { id:form.id(&at_place), label:"Where it counts", value:place.clone(), options, error:problem(&form,&at_place),
                    on_select:move |id:String| {
                        let id = if id.is_empty() { Value::Null } else { Value::String(id) };
                        body.write().set(&at_place,id);
                    } }
            }
        }
    }
}

/// Two fields that lead to a server: the settings entry and a route in it.
/// A person sees the name of the server.
#[component]
pub(in crate::kraken::editor) fn ServerField(form: Form, path: String, label: String) -> Element {
    let atlas = use_context::<Atlas>();
    let mut body = form.body;
    let target = at(&form, &path);
    let world = atlas.read();
    let current = world.behind(&target).unwrap_or_default().to_owned();
    let chosen = !super::super::text(&target["network"]).is_empty();
    let mut options = world
        .servers
        .iter()
        .map(|server| Choice::new(&server.id, &server.name))
        .collect::<Vec<_>>();
    let gone = chosen && world.server(&current).is_none();
    if !chosen || gone {
        let words = if atlas.loading() {
            "Looking for servers…"
        } else if gone {
            "A place that is not here"
        } else {
            "Choose a game or a server"
        };
        options.insert(0, Choice::new(&current, words));
    }
    let empty = world.servers.is_empty() && !atlas.loading();
    rsx! {
        Select { id:form.id(&child(&path,"route")), label, value:current, options, error:problem(&form,&path),
            hint:empty.then(||"There is no server that players can join here yet.".to_owned()),
            on_select:move |group:String| {
                if group.is_empty() { return; }
                let mut target = body.peek().payload.pointer(&path).cloned().unwrap_or_default();
                for (field,value) in settle::server(&group) { target[field] = value; }
                body.write().set(&path,target);
            } }
    }
}

#[component]
fn Event(form: Form, path: String) -> Element {
    let mut body = form.body;
    let game = super::super::text(&at(&form, &child(&path, "game")));
    use_names(&form, vec![game.clone()]);
    let faces = use_context::<Faces>().0;
    let events = faces.read().get(&game).map(|face| {
        face.payload["events"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    let at_event = child(&path, "event");
    let value = super::super::text(&at(&form, &at_event));
    if game.is_empty() {
        return rsx! {};
    }
    let Some(events) = events else {
        return rsx! { p { class:"ui-field-help", "Looking at the game…" } };
    };
    if events.is_empty() {
        return rsx! { p { class:"ui-field-help", "This game does not listen for anything yet." } };
    }
    let mut options = events
        .iter()
        .map(|event| Choice::new(event, crate::kraken::names::words(event)))
        .collect::<Vec<_>>();
    if !events.contains(&value) {
        options.insert(0, Choice::new(&value, "Choose what to tell it"));
    }
    rsx! {
        Select { id:form.id(&at_event), label:"What to tell it", value, options, error:problem(&form,&at_event),
            on_select:move |event| body.write().set(&at_event,Value::String(event)) }
    }
}

/// Input that a click can fill in: the same words and numbers for everybody.
fn inputs(schema: &Value) -> BTreeMap<String, Value> {
    let resolve = |node: &Value| -> Value {
        let node = node["$ref"]
            .as_str()
            .and_then(|at| schema.pointer(at.trim_start_matches('#')))
            .unwrap_or(node);
        node["anyOf"]
            .as_array()
            .and_then(|all| all.iter().find(|one| one["type"] != "null"))
            .unwrap_or(node)
            .clone()
    };
    schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, node)| (name.clone(), resolve(node)))
        .collect()
}

fn accepts(node: &Value, wanted: &str) -> bool {
    node["type"] == wanted
        || node["type"]
            .as_array()
            .is_some_and(|all| all.iter().any(|one| one == wanted))
}

#[component]
fn Task(form: Form, path: String) -> Element {
    let cms = use_context::<Cms>();
    let mut body = form.body;
    let mut search = use_signal(String::new);
    let action = at(&form, &path);
    let name = super::super::text(&action["operation"]);
    let catalog = cms.session.catalog.read();
    let task = catalog.iter().find(|op| op.name == name);
    let term = search().trim().to_lowercase();
    let found = catalog
        .iter()
        // Reading something does nothing for a player who clicks.
        .filter(|op| op.supports_plan)
        .filter(|op| {
            term.len() > 1 && (op.summary.to_lowercase().contains(&term) || op.name.contains(&term))
        })
        .take(8)
        .map(|op| (op.name.clone(), op.summary.clone()))
        .collect::<Vec<_>>();
    let id = form.id(&path);
    let words = action["parameters"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let fields = task.map(|op| inputs(&op.input_schema)).unwrap_or_default();
    let missing = fields
        .iter()
        .filter(|(name, _)| !words.contains_key(*name))
        .map(|(name, _)| Choice::new(name, crate::kraken::names::words(name)))
        .collect::<Vec<_>>();
    let at_words = child(&path, "parameters");
    rsx! {
        div { class:"kr-stack",
            if name.is_empty() {
                SearchField { id:"{id}-find", label:"Which task", placeholder:"Start a server", value:search(), on_edit:move |next|search.set(next) }
                div { class:"ce-choices",
                    for (index,(key,summary)) in found.into_iter().enumerate() {
                        button { key:"{key}", id:"{id}-task-{index}", class:"ce-choice", r#type:"button",
                            onclick:{
                                let at = path.clone();
                                move |_| body.write().set(&at,json!({"kind":"run_operation","operation":key,"parameters":{}}))
                            },
                            span { "{summary}" } }
                    }
                }
            } else {
                div { class:"ui-row ce-between",
                    strong { {task.map_or_else(||crate::kraken::names::words(&name),|op|op.summary.clone())} }
                    Button { label:"Choose another task", size:ControlSize::Small, variant:ButtonVariant::Quiet,
                        on_press:{ let at=path.clone(); move |_| body.write().set(&at,json!({"kind":"run_operation","operation":"","parameters":{}})) } }
                }
                for (key,value) in &words {
                    div { key:"{key}", class:"ce-removable",
                        if value.is_boolean() {
                            Switch { id:form.id(&child(&at_words,key)), label:crate::kraken::names::words(key), checked:value==true,
                                on_toggle:{ let at=child(&at_words,key); move |yes| body.write().set(&at,Value::Bool(yes)) } }
                        } else {
                            TextField { id:form.id(&child(&at_words,key)), label:crate::kraken::names::words(key),
                                kind:if value.is_number() { TextKind::Number } else { TextKind::Text },
                                value:value.as_str().map_or_else(||value.to_string(),str::to_owned),
                                on_edit:{
                                    let at = child(&at_words,key);
                                    let number = fields.get(key).is_some_and(|node|accepts(node,"integer")) || value.is_number();
                                    move |typed:String| {
                                        let value = typed.parse::<i64>().ok().filter(|_|number).map_or(Value::String(typed),|n|json!(n));
                                        body.write().set(&at,value);
                                    }
                                } }
                        }
                        Button { label:"Remove {crate::kraken::names::words(key)}", icon:atoll_ui::Glyph::Close, icon_only:true, variant:ButtonVariant::Quiet, size:ControlSize::Small,
                            on_press:{ let (at,key)=(at_words.clone(),key.clone()); move |_| body.write().remove(&at,&key) } }
                    }
                }
                if !missing.is_empty() && words.len() < 16 {
                    Select { id:"{id}-add", label:"Say more about it", value:"",
                        options:std::iter::once(Choice::new("","Choose what to set")).chain(missing).collect::<Vec<_>>(),
                        on_select:{
                            let (at,fields) = (at_words.clone(),fields.clone());
                            move |key:String| if let Some(node) = fields.get(&key) {
                                let value = if accepts(node,"boolean") { json!(false) } else if accepts(node,"integer") { json!(1) } else { json!("") };
                                body.write().set(&child(&at,&key),value);
                            }
                        } }
                }
            }
            if let Some(words) = problem(&form,&path) { p { class:"ui-field-error", "{words}" } }
            p { class:"ui-field-help", "Players cannot start this until an Owner approves it." }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use atoll_kraken::builtin::BindingCatalog;

    /// A new kind of action needs a choice here, or nobody can make it.
    #[test]
    fn every_action_of_the_type_can_be_chosen() {
        let menu = BindingCatalog::default()
            .schemas()
            .into_iter()
            .find(|schema| schema.id == "atoll.menu")
            .unwrap()
            .json_schema;
        let action = menu["$defs"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(name, _)| *name == "Action")
            .unwrap()
            .1;
        let mut kinds = action["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["properties"]["kind"]["const"].as_str().unwrap())
            .collect::<Vec<_>>();
        let mut known = KINDS.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        kinds.sort_unstable();
        known.sort_unstable();
        assert_eq!(kinds, known);
        for branch in action["oneOf"].as_array().unwrap() {
            let kind = branch["properties"]["kind"]["const"].as_str().unwrap();
            let start = first(kind, &World::default(), &[]);
            for (field, _) in branch["properties"].as_object().unwrap() {
                assert!(start.get(field).is_some(), "{kind} has no {field}");
            }
        }
    }

    #[test]
    fn one_server_is_chosen_at_once() {
        let mut world = World::default();
        assert_eq!(first("transfer", &world, &[])["network"], "");
        world.servers.push(super::super::Server {
            id: "grp_1".into(),
            name: "Lobby".into(),
            ..Default::default()
        });
        let action = first("transfer", &world, &[]);
        assert_eq!(world.behind(&action), Some("grp_1"));
        world.settings = vec![("cnt_1".into(), true, json!({"routes":{"hub":"grp_1"}}))];
        let stored = json!({"kind":"transfer","network":"cnt_1","route":"hub"});
        assert_eq!(world.behind(&stored), Some("grp_1"));
    }

    #[test]
    fn another_word_keeps_the_entry_only_if_it_fits() {
        let word = |entry: &str, word: &str| Word {
            word: word.into(),
            label: "Do it".into(),
            entry: entry.into(),
        };
        let words = [
            word("trail.quest", "accept"),
            word("trail.quest", "turn_in"),
        ];
        let mut chosen = click(&words[0], &Value::Null);
        assert_eq!(chosen["entry"], "");
        assert!(declared(&words, &chosen).is_some_and(|word| word.word == "accept"));
        chosen["entry"] = json!("cnt_beacon");
        chosen["place"] = json!("cnt_pier");
        let next = click(&words[1], &chosen);
        assert_eq!(next["action"], "turn_in");
        assert_eq!([&next["entry"], &next["place"]], ["cnt_beacon", "cnt_pier"]);
        let other = click(&word("trail.place", "visit"), &next);
        assert_eq!(other["entry"], "");
        assert_eq!(other["place"], Value::Null);
        // Written by hand, or from a part that is gone.
        assert!(
            declared(
                &words,
                &json!({"kind":"interact","family":"trail.quest","action":"acept"})
            )
            .is_none()
        );
    }

    #[test]
    fn a_click_offers_the_kinds_of_parts_and_the_places_of_the_chosen_entry() {
        let rows = |ids: &[&str]| {
            ids.iter()
                .map(|id| Choice::new(*id, *id))
                .collect::<Vec<_>>()
        };
        let def = Definition {
            targets: BTreeMap::from([
                ("atoll.map".to_owned(), rows(&["cnt_harbor"])),
                ("trail.place".to_owned(), rows(&["cnt_pier", "cnt_hill"])),
            ]),
            ..Default::default()
        };
        let parts = from_parts(&def);
        let start = first("interact", &World::default(), &parts);
        assert_eq!(start["family"], "trail.place");
        assert_eq!(start["place"], Value::Null);
        let two = ["trail.place".to_owned(), "trail.quest".to_owned()];
        assert_eq!(first("interact", &World::default(), &two)["family"], "");
        let quest = json!({"title":"cnt_hill, but only as a word","steps":[
            {"map":"cnt_harbor","place":"cnt_pier"},{"map":"cnt_harbor","place":"cnt_pier"}]});
        assert_eq!(
            places(&def, &quest),
            BTreeMap::from([("cnt_pier".to_owned(), "trail.place".to_owned())])
        );
    }
}
