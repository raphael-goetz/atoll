//! What it is, its name, and the one or two things without which it cannot
//! exist. Nothing is written until the editor has a valid document. The editor
//! owns the normal plan, version check and save.

use super::*;
use crate::kraken::editor::{
    controls::{picker, place},
    entry_key, kept,
    kinds::{
        self, Need,
        menu::{games, rows},
    },
};
use atoll_ui::{Icon, Modal, ModalKind, RadioGroup, TextField};

/// One handoff in this network and environment. Use the editor's schema
/// and defaults rather than fetching and seeding the same type twice.
#[derive(Clone, PartialEq)]
pub(in crate::kraken) struct Start {
    pub schema: String,
    pub version: u32,
    key: String,
    name: String,
    original: Option<Value>,
    file: Option<Value>,
    /// Answers to what this kind needs, each with its place.
    needs: Vec<(&'static str, Value)>,
}

impl Start {
    /// Only a new figure gets a click assigned here. Opening an existing
    /// figure must never replace a conversation or an action.
    pub(in crate::kraken) async fn opener(
        cms: Cms,
        schema: String,
        name: String,
        menu: String,
    ) -> Option<Self> {
        let data = Catalog::load(cms, false).await.ok()?;
        let version = *data.versions.get(&schema)?.last()?;
        Some(Self {
            schema,
            version,
            key: new_key(&name, &data),
            name,
            original: None,
            file: None,
            needs: vec![("/on_click", json!({"kind":"open_menu","menu":menu}))],
        })
    }

    pub(in crate::kraken) fn fill(self, seed: Value, schema: &Value) -> (String, Value) {
        let copying = self.original.is_some();
        let seed = kinds::start_for(schema, &self.name).unwrap_or(seed);
        let mut payload = prepare(
            &self.schema,
            self.original.unwrap_or(seed),
            &self.name,
            self.file.as_ref(),
            copying,
        );
        for (path, value) in self.needs {
            put(&mut payload, path, value);
        }
        (self.key, payload)
    }
}

fn put(payload: &mut Value, path: &str, value: Value) {
    if let Some(place) = payload.pointer_mut(path) {
        *place = value;
    } else if let Some((parent, name)) = path.rsplit_once('/')
        && let Some(parent) = payload.pointer_mut(parent).and_then(Value::as_object_mut)
    {
        parent.insert(name.into(), value);
    }
}

fn new_key(name: &str, data: &Catalog) -> String {
    let base = entry_key(name);
    let mut key = base.clone();
    let mut suffix = 2;
    while data.entries.iter().any(|entry| entry.pin.key == key) {
        key = format!("{base}_{suffix}");
        suffix += 1;
    }
    key
}

/// Half a sentence for the list of kinds.
fn about(schema: &str) -> &'static str {
    match schema {
        "atoll.item" => "Something to hold, wear or use",
        "atoll.menu" => "Items to click in a chest window",
        "atoll.npc" => "Somebody who stands there and talks",
        "atoll.hologram" => "Lines that float in the world",
        "atoll.kit" => "Items that players get together",
        "atoll.mob" => "A creature with your own model",
        "atoll.block" => "A block with your own look",
        "atoll.furniture" => "Something to place, sit on or click",
        "atoll.rig" => "A model with moving parts",
        "atoll.reward" => "What players get for something",
        "atoll.sound" => "Your own sound file",
        "atoll.sound_emitter" => "A sound that plays at one point",
        "atoll.scene" => "Camera, sounds and movement in a row",
        "atoll.sidebar" => "Lines at the right edge of the screen",
        "atoll.tab_list" => "What players see when they press Tab",
        "atoll.message" => "A line for the chat or the screen",
        "atoll.hud" => "Pictures and numbers over the game",
        "atoll.font" => "Signs and pictures to use in texts",
        _ => "A type of your own network",
    }
}

const COMMON: &[&str] = &[
    "atoll.item",
    "atoll.menu",
    "atoll.npc",
    "atoll.hologram",
    "atoll.kit",
    "atoll.mob",
    "atoll.block",
];

/// These exist once and are changed where they live. Nobody makes a second
/// one by accident; the list shows them with the technical details.
const RARE: &[&str] = &[
    "atoll.game",
    "atoll.network_settings",
    "atoll.motd",
    "atoll.server_list",
];

/// Start of a choice that stands for a list of an installed part.
const LIST: &str = "list:";

fn capital(name: &str) -> String {
    let mut letters = name.chars();
    letters
        .next()
        .map(|c| c.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// The first page: pick what to make by its picture.
#[component]
fn KindList(kinds: Vec<Kind>, on_choose: EventHandler<Kind>) -> Element {
    let technical =
        try_consume_context::<atoll_ui::page::TechnicalDetails>().is_some_and(|show| (show.0)());
    let common = COMMON
        .iter()
        .filter_map(|schema| kinds.iter().find(|kind| kind.schema == *schema).cloned())
        .collect::<Vec<_>>();
    let mut more = kinds
        .into_iter()
        .filter(|kind| {
            kind.schema != "atoll.map"
                && !COMMON.contains(&kind.schema.as_str())
                && (technical || !RARE.contains(&kind.schema.as_str()))
        })
        .collect::<Vec<_>>();
    more.sort_by_cached_key(|kind| names::rank(&kind.schema));
    let card = move |kind: Kind| {
        let short = kind
            .schema
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_owned();
        rsx! {
            button { key:"{kind.schema}", id:"kr-kind-{short}", class:"ce-kind", r#type:"button",
                onclick:{ let kind=kind.clone(); move |_| on_choose.call(kind.clone()) },
                Icon { glyph:kinds::glyph(&kind.schema), size:24 }
                span { strong { {capital(&kind_name(&kind.schema))} } span { class:"ui-field-help", {about(&kind.schema)} } }
            }
        }
    };
    rsx! {
        div { class:"ce-kinds", for kind in common { {card(kind)} } }
        if !more.is_empty() {
            details { class:"ui-disclosure",
                summary { id:"kr-more-kinds", "More kinds" }
                div { class:"ce-kinds", for kind in more { {card(kind)} } }
            }
        }
    }
}

/// One thing without which this kind cannot exist.
#[component]
fn Asked(
    need: Need,
    schema: String,
    index: usize,
    data: Rc<Catalog>,
    faces: Signal<Faces>,
    draft: String,
    mut answers: Signal<BTreeMap<usize, Value>>,
    tried: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let id = format!("kr-need-{index}");
    let value = answers.read().get(&index).cloned().unwrap_or_default();
    let missing = (tried && value.is_null()).then(|| "Choose one.".to_owned());
    let places = use_resource(move || async move {
        match need {
            Need::Place { .. } => place::everywhere(cms).await,
            _ => Ok(Vec::new()),
        }
    });
    let emitter = schema == "atoll.sound_emitter";
    let choose = move |answer: String| {
        let value = match need {
            _ if answer.is_empty() => Value::Null,
            Need::Place { .. } => place::place(&answer).unwrap_or_default(),
            Need::Entry { .. } if emitter => {
                kinds::game_sound(&answer).unwrap_or(Value::String(answer))
            }
            _ => Value::String(answer),
        };
        answers.write().insert(index, value);
    };
    match need {
        Need::File { .. } if schema == "atoll.block" => rsx! {
            kinds::block::Appearance { id,value,error:missing,
                // A second picture supersedes the first as soon as it is
                // chosen. Create must wait for the new model to be ready.
                on_pending:move |_| { answers.write().remove(&index); },
                on_select:move |file| { answers.write().insert(index,file); } }
        },
        Need::File { path, label } => rsx! {
            crate::library::AssetField { id, label, field:if schema=="atoll.rig" {"/rig"} else {path}, value, inline_upload:true,
                error:(tried && !answers.read().contains_key(&index)).then(||"Choose a file.".to_owned()),
                on_select:move |file| { answers.write().insert(index,file); } }
        },
        Need::Entry {
            family, label, new, ..
        } => {
            let mut seen = BTreeSet::new();
            let mut options = data
                .entries
                .iter()
                .filter(|row| {
                    row.pin.schema == family
                        && !row.pin.tombstone
                        && (row.draft.is_empty() || row.draft == draft)
                        && seen.insert(row.pin.id.clone())
                })
                .map(|row| Choice::new(&row.pin.id, row.label(&data, &faces.read())))
                .collect::<Vec<_>>();
            options.sort_by_cached_key(|row| row.label.to_lowercase());
            if emitter {
                options.extend(
                    kinds::GAME_SOUNDS
                        .iter()
                        .map(|(key, name)| Choice::new(*key, format!("{name} (in the game)"))),
                );
            }
            let file = matches!(family, "atoll.rig" | "atoll.sound");
            let empty = options.is_empty() && !new && !file;
            if file && let Some(name) = picker::file_label(&value) {
                options.push(Choice::new(
                    value.as_str().unwrap_or_default(),
                    format!("{name} (new)"),
                ));
            }
            let first = if new && schema == "atoll.furniture" {
                "Make the item for it".to_owned()
            } else if new {
                format!("A new {} with this name", kind_name(family))
            } else {
                format!(
                    "Choose {}",
                    crate::kraken::editor::controls::picker::article(family)
                )
            };
            options.insert(0, Choice::new("", first));
            rsx! {
                Select { id:id.clone(), label, options, value:value.as_str().or_else(||value["event"].as_str()).unwrap_or_default().to_owned(),
                    error:missing.filter(|_|!new),
                    hint:empty.then(||format!("There is no {} yet. Make one first.",kind_name(family))),
                    on_select:choose }
                if file { picker::FromFile { id:"{id}-file",family,on_choose:choose } }
            }
        }
        Need::Place { .. } => {
            let mut options = match places.read().as_ref() {
                Some(Ok(rows)) => rows.clone(),
                _ => Vec::new(),
            };
            options.insert(0, Choice::new("", "Choose a server or a map"));
            rsx! {
                Select { id, label:"Where", options, value:place::key(&value), error:missing, on_select:choose }
            }
        }
    }
}

fn asset_field(schema: &str) -> Option<&'static str> {
    match schema {
        "atoll.rig" | "atoll.block" | "atoll.item" => Some("/model"),
        "atoll.furniture" => Some("/shape/model"),
        "atoll.font" => Some("/glyphs/icon/source"),
        "atoll.sound" => Some("/variants/0/source/asset"),
        _ => None,
    }
}

/// A copy gets its new name in every language that had the old one.
fn rename(text: &mut Value, name: &str) {
    let words = json!(kinds::literal(name));
    if let Some(all) = text["translations"].as_object_mut() {
        all.values_mut().for_each(|value| *value = words.clone());
    }
    text["packaged"] = words;
}

fn prepare(
    schema: &str,
    mut payload: Value,
    name: &str,
    asset: Option<&Value>,
    copy: bool,
) -> Value {
    if schema == "atoll.item" {
        if !copy {
            payload = kinds::start(schema, name).unwrap_or_default();
        }
        payload["display_name"] = json!([{"text":name}]);
    } else if let Some(fields) = payload.as_object_mut() {
        for field in ["display_name", "name", "title"] {
            // A copy keeps its other texts. The name of a new one is in all
            // its texts already.
            if copy
                && fields
                    .get(field)
                    .is_some_and(|v| v["translations"].is_object())
            {
                rename(&mut fields[field], name);
                break;
            }
            if let Some(text) = fields.get_mut(field).filter(|v| v.is_string()) {
                *text = json!(name);
                break;
            }
        }
    }
    if !copy {
        kinds::fill_texts(&mut payload, name);
    }
    if let Some(file) = asset {
        match schema {
            "atoll.rig" | "atoll.item" => payload["model"] = file.clone(),
            "atoll.block" => kinds::block::apply(&mut payload, file),
            "atoll.furniture" => payload["shape"]["model"] = file.clone(),
            "atoll.sound" => payload["variants"] = json!([{"source":{"kind":"file","asset":file}}]),
            "atoll.font" => {
                payload["glyphs"] =
                    json!({"icon":{"kind":"bitmap","source":file,"height":8,"ascent":7}})
            }
            _ => {}
        }
    }
    payload
}

fn name_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some("Give it a name.");
    }
    if name.len() > 96 {
        return Some("Use a shorter name.");
    }
    None
}

#[component]
pub(super) fn New(
    data: Rc<Catalog>,
    kinds: Vec<Kind>,
    mut starter: Signal<Kind>,
    draft: String,
    replace: bool,
    /// The library shows one kind only, so its button makes that one.
    direct: bool,
    faces: Signal<Faces>,
    on_refresh: EventHandler<()>,
    on_close: EventHandler<()>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut start = use_context::<Signal<Option<Start>>>();
    let mut name = use_signal(|| None::<String>);
    let mut method = use_signal(|| "empty".to_owned());
    let mut asset = use_signal(|| Value::Null);
    let mut copy = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut tried = use_signal(|| false);
    let mut answers = use_signal(BTreeMap::<usize, Value>::new);
    let many = !replace && kinds.len() > 1;
    let mut listing = use_signal(|| many && !direct);
    let can_read_games =
        crate::content::use_allowed(cms.session.catalog, &["game.list", "game.get"]);
    let destinations = use_resource(move || async move {
        if !listing() && starter().schema == "atoll.menu" && can_read_games() {
            games::load(cms).await
        } else {
            Ok(Vec::new())
        }
    });
    let shelf = use_hook(|| {
        let account = try_consume_context::<Signal<crate::auth::SignedIn>>()
            .and_then(|account| account.peek().0.clone());
        kept::Shelf::new(cms, account.as_deref())
    });
    let mut error = use_signal(|| None::<String>);
    let Kind {
        schema, version, ..
    } = starter();
    let mut renewed = use_signal(|| None::<String>);
    let newest = data
        .versions
        .get(&schema)
        .and_then(|all| all.last().copied());
    use_effect(use_reactive((&newest,), move |(newest,)| {
        if renewed.read().is_some()
            && let Some(newest) = newest
            && newest > starter.peek().version
        {
            starter.write().version = newest;
        }
    }));
    let label = kind_name(&schema);
    let needs = kinds::needs(&schema);
    // What was left behind here before a save.
    let waiting = shelf
        .read(&kept::name("", &schema))
        .map(|kept| title(&kept.key, &kept.payload));
    let open = if draft.is_empty() {
        shelf.changes().unwrap_or_default()
    } else {
        draft.clone()
    };
    let sources = data
        .entries
        .iter()
        .filter(|row| {
            row.pin.schema == schema
                && row.pin.schema_version == version
                && !row.pin.tombstone
                && !row.delegated
        })
        .collect::<Vec<_>>();
    let can_choose = crate::content::use_allowed(cms.session.catalog, &["asset.list"]);
    let field = asset_field(&schema)
        .filter(|_| can_choose() && !needs.iter().any(|need| matches!(need, Need::File { .. })));
    let menu = schema == "atoll.menu";
    let games = destinations.read();
    let open_games = games
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let mut methods = vec![Choice::new(
        "empty",
        if menu {
            "Empty".to_owned()
        } else {
            format!("A plain {label}")
        },
    )];
    if menu && games::available(&open_games) {
        methods.push(Choice::new("games", "Your open games"));
    }
    let mut lists = if menu {
        crate::parts::rows()
    } else {
        Vec::new()
    };
    // The network of `atoll up` gets new types at the next start. Any other
    // one keeps what it has until somebody installs them.
    let outdated = version < rows::VERSION && !lists.is_empty();
    if outdated {
        lists.clear();
    }
    let receipt = renewed().filter(|_| menu && !outdated);
    methods.extend(lists.iter().map(|row| {
        let words = format!("{} · for each player", row.title);
        Choice::new(format!("{LIST}{}", row.list), words)
    }));
    match sources.as_slice() {
        [] => {}
        [only] => methods.push(Choice::new(
            "copy",
            format!("Copy of {}", only.label(&data, &faces.read())),
        )),
        _ => methods.push(Choice::new("copy", "Copy of…")),
    }
    if field.is_some() {
        methods.push(Choice::new("asset", "From the asset library"));
    }
    let chosen = method();
    let mut choices = Vec::new();
    let original = match (chosen.as_str(), sources.as_slice()) {
        ("copy", [only]) => Some(*only),
        ("copy", rows) => {
            let selected = copy();
            let mut original = None;
            for row in rows {
                let id = row.selection();
                if id == selected {
                    original = Some(*row);
                }
                let label = row.label(&data, &faces.read());
                let from = if row.name == label || row.name.is_empty() {
                    row.detail(&data)
                } else {
                    row.name.clone()
                };
                choices.push(Choice::new(id, format!("{label} · {from}")));
            }
            choices.sort_by_cached_key(|s| s.label.to_lowercase());
            choices.insert(0, Choice::new("", "Choose what to copy"));
            original
        }
        _ => None,
    };
    let suggested = name().unwrap_or_else(|| {
        original
            .map(|row| format!("Copy of {}", row.label(&data, &faces.read())))
            .unwrap_or_default()
    });
    let missing_source = chosen == "copy" && original.is_none();
    let list = chosen.strip_prefix(LIST).map(str::to_owned);
    // These bring everything that the menu needs.
    let complete = chosen == "copy" || chosen == "games" || list.is_some();
    let missing_need = !complete
        && needs.iter().enumerate().any(|(index, need)| {
            !matches!(need, Need::Entry { new: true, .. })
                && answers.read().get(&index).is_none_or(Value::is_null)
        });
    let missing_file = chosen == "asset" && asset.read()["hash"].as_str().is_none();
    let submit = {
        let original = original.cloned();
        let value = suggested.clone();
        let kind = schema.clone();
        let data = data.clone();
        move |_| {
            if pending() {
                return;
            }
            tried.set(true);
            let name = value.trim().to_owned();
            if name_problem(&name).is_some() || missing_file || missing_source || missing_need {
                return;
            }
            let original = original.clone();
            let file = needs
                .iter()
                .position(|need| matches!(need, Need::File { .. }))
                .filter(|_| original.is_none())
                .and_then(|index| answers.peek().get(&index).cloned())
                .or_else(|| (method() == "asset").then(|| asset.read().clone()));
            let given = if let Some(list) = &list {
                vec![("/pages", json!([])), ("/list", json!(list))]
            } else if method() == "games" {
                if !menu || !games::available(&open_games) {
                    error.set(Some("Choose how to start the menu again.".into()));
                    return;
                }
                games::seed(&name, &open_games)
            } else if original.is_some() {
                Vec::new()
            } else {
                needs
                    .iter()
                    .enumerate()
                    .filter_map(|(index, need)| {
                        let answer = answers.peek().get(&index).cloned().unwrap_or_default();
                        match *need {
                            Need::Entry {
                                family,
                                path,
                                new: true,
                                ..
                            } if answer.is_null() => {
                                let wish = crate::kraken::editor::new_entry(family, &name);
                                Some((path, json!(wish)))
                            }
                            // The file goes in below, with what belongs to it.
                            Need::File { .. } => None,
                            Need::Entry { path, .. } | Need::Place { path } => {
                                (!answer.is_null()).then_some((path, answer))
                            }
                        }
                    })
                    .collect()
            };
            let key = new_key(&name, &data);
            let given: Vec<(&'static str, Value)> = given;
            let kind = kind.clone();
            let draft = draft.clone();
            pending.set(true);
            error.set(None);
            spawn(async move {
                let initial = match original {
                    Some(row) => row
                        .read(cms)
                        .await
                        .map(|mut row| Some(row["payload"].take())),
                    None => Ok(None),
                };
                match initial {
                    Ok(original) => {
                        start.set(Some(Start {
                            schema: kind.clone(),
                            version,
                            key,
                            name,
                            original,
                            file,
                            needs: given,
                        }));
                        let editor = View::Entry {
                            schema: kind,
                            version,
                            id: String::new(),
                            draft,
                        };
                        if replace {
                            cms.nav.replace(editor.route(Some(cms.network), cms.env));
                        } else {
                            cms.go(editor);
                        }
                    }
                    Err(_) => {
                        error.set(Some(
                            "The copy could not be made. Try again in a moment.".into(),
                        ));
                        pending.set(false);
                    }
                }
            });
        }
    };
    let action = rsx! {
        Button { label:"Create {label}", variant:ButtonVariant::Game,
            id:"kr-start", pending:pending().then(|| "Opening editor".to_owned()), on_press: submit }
    };
    if listing() {
        return rsx! {
            Modal { id:"kr-create",title:"What do you want to make?",kind:ModalKind::Form,on_dismiss:on_close,
                KindList { kinds, on_choose:move |kind| {
                    starter.set(kind);
                    method.set("empty".into());
                    asset.set(Value::Null);
                    copy.set(String::new());
                    answers.write().clear();
                    error.set(None);
                    tried.set(false);
                    listing.set(false);
                } }
            }
        };
    }
    rsx! {
        Modal { id:"kr-create",title:"New {label}",kind:ModalKind::Form,on_dismiss:on_close,pending:pending(),actions:action,
            div { class:"k-stack",
                if many {
                    div { Button { id:"kr-kinds", label:"Something else", icon:Glyph::ArrowLeft, variant:ButtonVariant::Quiet, disabled:pending(),
                        on_press:move |_| listing.set(true) } }
                }
                if let Some(waiting) = waiting {
                    div { class:"ui-row ce-between", role:"status",
                        span { "“{waiting}” is not saved yet." }
                        Button { id:"kr-keep-working", label:"Keep working on it", on_press:{
                            let kind = schema.clone();
                            move |_| cms.go(View::Entry { schema:kind.clone(), version, id:String::new(), draft:String::new() })
                        } }
                    }
                }
                TextField { id:"kr-new-name",label:"Name",value:suggested.clone(),disabled:pending(),autofocus:true,
                    error:tried().then(|| name_problem(&suggested)).flatten().map(str::to_owned),
                    on_edit:move |s| name.set(Some(s)) }
                if methods.len() > 1 {
                    RadioGroup { id:"kr-new-kind",label:"Start with",options:methods,value:chosen.clone(),disabled:pending(),
                        on_select:move |v| { method.set(v); error.set(None); } }
                }
                if outdated {
                    p { class:"ui-field-help","A menu can also show the list of an installed part. This network needs the current built-in types for that." }
                    options::Install { on_done:move |message| {
                        renewed.set(Some(message));
                        on_refresh.call(());
                    } }
                }
                if let Some(message) = receipt {
                    p { role:"status",class:"ui-field-help","{message}" }
                }
                if !choices.is_empty() {
                    Select { id:"kr-new-copy",label:"Copy of",options:choices,value:copy(),disabled:pending(),
                        error:(tried() && missing_source).then(||"Choose something to copy.".to_owned()),
                        on_select:move |v| copy.set(v) }
                }
                if chosen == "asset" && let Some(field) = field {
                    crate::library::AssetField { id:"kr-new-asset",label:"File",field,value:asset(),choose_only:true,
                        error:(tried() && missing_file).then(|| "Choose a file.".to_owned()),
                        on_select: move |v| asset.set(v) }
                }
                if menu && chosen == "games" {
                    p { class:"ui-field-help","Each game gets a button. Players can open the menu with a new compass once you give it to them." }
                } else if chosen.starts_with(LIST) {
                    p { class:"ui-field-help","Every player sees rows of their own. The installed part brings the texts and the pictures." }
                } else if menu && chosen == "empty" {
                    p { class:"ui-field-help","Every page needs one item. It starts without an action." }
                    if matches!(games.as_ref(),Some(Err(_))) {
                        p { class:"ui-field-help","Couldn’t load your open games. You can still add buttons yourself." }
                    }
                }
                if !complete {
                    for (index,need) in needs.iter().enumerate() {
                        Asked { key:"{schema}-{index}", schema:schema.clone(), need:*need, index, data:data.clone(), faces, draft:open.clone(), answers, tried:tried() }
                    }
                }
                if let Some(message) = error() {
                    p { class:"ui-field-error",role:"alert","{message}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_items_have_a_valid_name_and_copies_keep_their_behavior() {
        let empty = prepare("atoll.item", Value::Null, "Key", None, false);
        let item: atoll_content::Item = serde_json::from_value(empty.clone()).unwrap();
        assert_eq!(item.material.to_string(), "minecraft:paper");
        assert!(crate::content::errors("atoll.item", &empty).is_empty());
        let mut source = empty;
        source["components"] = json!({"max_stack_size":1});
        let next = prepare("atoll.item", source.clone(), "Another key", None, true);
        assert_eq!(title("x:y", &next), "Another key");
        assert_eq!(next["components"], source["components"]);
        assert_eq!(title("x:y", &source), "Key");
    }

    #[test]
    fn names_become_safe_keys_and_do_not_need_latin_letters() {
        assert_eq!(
            new_key("Moon / Sword", &Catalog::default()),
            "studio:moon_sword"
        );
        assert_ne!(
            new_key("空", &Catalog::default()),
            new_key("星", &Catalog::default())
        );
        assert!(name_problem("   ").is_some());
        assert!(name_problem("Blue key").is_none());
    }

    #[test]
    fn library_seeds_bind_the_actual_selected_file() {
        let asset = json!({"path":"port:textures/coin.png","hash":"a".repeat(64)});
        for schema in [
            "atoll.item",
            "atoll.furniture",
            "atoll.sound",
            "atoll.font",
            "atoll.rig",
            "atoll.block",
        ] {
            let value = prepare(schema, json!({}), "Coin", Some(&asset), false);
            assert_eq!(value.pointer(asset_field(schema).unwrap()), Some(&asset));
        }
    }
}
