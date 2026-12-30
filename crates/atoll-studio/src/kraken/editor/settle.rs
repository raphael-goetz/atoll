//! A person chooses "Lobby" or "New item: Coin". The saved document needs a
//! route in the network settings and the ID of an item. Until the next save
//! the document holds the wish itself, so undo and the kept copy know it too.
//! The save makes what is missing in the same set of changes, then stores the
//! entry with the real IDs. Each step is found again if a save stops halfway.

use atoll_types::{ApiError, ErrorCode};
use serde_json::{Value, json};

use super::{Record, child, kinds, references::SETTINGS, text};
use crate::kraken::Cms;

const SERVER: &str = "server:";
const NEW: &str = "new:";
// The control character keeps this internal marker out of player text.
const ICON: &str = "\u{1f}icon:";

pub(super) fn icon(material: &str, name: &str) -> String {
    format!("{ICON}{material}:{name}")
}

fn icon_parts(value: &str) -> Option<(&str, &str)> {
    let (material, name) = value.strip_prefix(ICON)?.split_once(':')?;
    matches!(
        material,
        "compass" | "lantern" | "leather_boots" | "red_banner" | "slime_ball" | "paper"
    )
    .then_some((material, name))
}

/// The two fields of an action that lead to a server or a game.
pub(super) fn server(group: &str) -> [(&'static str, Value); 2] {
    let wish = format!("{SERVER}{group}");
    [("network", json!(wish)), ("route", json!(wish))]
}

pub(super) fn wished_server(network: &Value) -> Option<&str> {
    network.as_str()?.strip_prefix(SERVER)
}

/// A reference to an entry that the next save makes.
pub(in crate::kraken) fn new_entry(family: &str, name: &str) -> String {
    format!("{NEW}{family}:{name}")
}

/// Keep the selected revision with the wish, even across a reload. Only the
/// reference goes to Kraken, never model or audio bytes.
pub(in crate::kraken) fn from_file(family: &str, file: &Value) -> Option<String> {
    let path = file["path"].as_str()?;
    let hash = file["hash"].as_str()?;
    Some(new_entry(family, &format!("{hash}:{path}")))
}

pub(super) fn file_entry(family: &str, name: &str) -> Option<Value> {
    let (hash, path) = name.split_once(':')?;
    let asset = json!({"path":path, "hash":hash});
    serde_json::from_value::<atoll_content::AssetRef>(asset.clone()).ok()?;
    match family {
        "atoll.rig" => Some(json!({"model":asset})),
        "atoll.sound" => Some(json!({"variants":[{"source":{"kind":"file","asset":asset}}]})),
        _ => None,
    }
}

pub(in crate::kraken) fn label<'a>(family: &str, name: &'a str) -> &'a str {
    if matches!(family, "atoll.rig" | "atoll.sound") {
        let file = crate::library::file_name(name);
        file.rsplit_once('.').map_or(file, |(stem, _)| stem)
    } else {
        name
    }
}

pub(super) fn wished_entry(value: &str) -> Option<(&str, &str)> {
    if let Some((_, name)) = icon_parts(value) {
        return Some(("atoll.item", name));
    }
    let wish = value.strip_prefix(NEW)?.split_once(':')?;
    // Somebody can write "new: this" in a text.
    wish.0.starts_with("atoll.").then_some(wish)
}

#[derive(Clone, Debug, PartialEq)]
enum Wish {
    Server(String),
    Entry(String),
}

fn find(value: &Value) -> Option<Wish> {
    match value {
        Value::String(s) => wished_entry(s).map(|_| Wish::Entry(s.clone())),
        Value::Array(rows) => rows.iter().find_map(find),
        Value::Object(fields)
            if fields.contains_key("packaged") && fields.contains_key("translations") =>
        {
            None
        }
        Value::Object(fields) => wished_server(&value["network"])
            .filter(|_| fields.contains_key("route"))
            .map(|group| Wish::Server(group.into()))
            .or_else(|| fields.values().find_map(find)),
        _ => None,
    }
}

/// Whether a save has something to make first.
pub(super) fn wishes(payload: &Value) -> bool {
    find(payload).is_some()
}

/// What a save made for one wish.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Made {
    Route {
        group: String,
        network: String,
        route: String,
    },
    Entry {
        wish: String,
        id: String,
    },
}

impl Made {
    /// Put the real thing everywhere the document wished for it.
    pub(super) fn fill(&self, value: &mut Value) {
        match value {
            Value::String(s) => {
                if let Self::Entry { wish, id } = self
                    && s == wish
                {
                    id.clone_into(s);
                }
            }
            Value::Array(rows) => rows.iter_mut().for_each(|row| self.fill(row)),
            Value::Object(fields) => {
                if fields.contains_key("packaged") && fields.contains_key("translations") {
                    return;
                }
                if let Self::Route {
                    group,
                    network,
                    route,
                } = self
                    && fields.contains_key("route")
                    && fields.get("network").and_then(wished_server) == Some(group.as_str())
                {
                    fields.insert("network".into(), json!(network));
                    fields.insert("route".into(), json!(route));
                }
                fields.values_mut().for_each(|field| self.fill(field));
            }
            _ => {}
        }
    }
}

/// Fulfil one wish of the document. Nothing is left to do on `None`.
pub(super) async fn next(
    cms: Cms,
    record: &mut Record,
    payload: &Value,
) -> Result<Option<Made>, ApiError> {
    match find(payload) {
        None => Ok(None),
        Some(Wish::Server(group)) => route(cms, record, group).await.map(Some),
        Some(Wish::Entry(wish)) => entry(cms, record, wish).await.map(Some),
    }
}

pub(super) fn route_name(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let base = super::slug(name, 48).unwrap_or_else(|| "place".into());
    let mut route = base.clone();
    let mut number = 2;
    while taken(&route) {
        route = format!("{base}_{number}");
        number += 1;
    }
    route
}

/// Entries of the network settings, the one that servers use first.
pub(super) async fn settings(
    cms: Cms,
    draft: &str,
) -> Result<Vec<(String, bool, Value)>, ApiError> {
    let mut rows = cms
        .pages("entry.search", json!({"schema":SETTINGS}))
        .await?
        .into_iter()
        .map(|row| text(&row["id"]))
        .collect::<Vec<_>>();
    let mut staged = Vec::new();
    if !draft.is_empty() {
        for row in cms.pages("draft.diff", json!({"draft_id":draft})).await? {
            let id = text(&row["id"]);
            if row["after"].is_null() || row["after"]["tombstone"] == true {
                rows.retain(|known| *known != id);
            } else if row["after"]["schema"] == SETTINGS {
                if !rows.contains(&id) {
                    rows.push(id.clone());
                }
                staged.push(id);
            }
        }
    }
    let live = if rows.len() > 1 {
        let env = cms
            .read("environment.get", json!({"environment":cms.environment()}))
            .await?;
        match env["active"].as_str() {
            Some(release) => cms
                .read("release.get", json!({"release_id":release}))
                .await?["content"]
                .take(),
            None => Value::Null,
        }
    } else {
        Value::Null
    };
    let mut found = Vec::new();
    for id in rows {
        let entry = if staged.contains(&id) {
            cms.read("draft.entry", json!({"draft_id":draft,"id":id}))
                .await?
        } else {
            cms.read("entry.get", json!({"id":id})).await?
        };
        if entry["tombstone"] != true {
            let used = live.get(&id).is_some();
            found.push((id, used, entry["payload"].clone()));
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(found)
}

fn existing(settings: &[(String, bool, Value)], group: &str) -> Option<(String, String)> {
    settings.iter().find_map(|(id, _, payload)| {
        let (route, _) = payload["routes"]
            .as_object()?
            .iter()
            .find(|(_, target)| *target == group)?;
        Some((id.clone(), route.clone()))
    })
}

fn receive(record: &mut Record, receipt: &Value, added: bool) -> Result<(), ApiError> {
    record.expected = receipt["edit_version"].as_u64().ok_or_else(|| {
        ApiError::new(
            ErrorCode::Conflict,
            "Reopen the saved change to verify its version.",
        )
    })?;
    record.changes += usize::from(added);
    Ok(())
}

async fn route(cms: Cms, record: &mut Record, group: String) -> Result<Made, ApiError> {
    let known = settings(cms, &record.draft).await?;
    if let Some((network, route)) = existing(&known, &group) {
        return Ok(Made::Route {
            group,
            network,
            route,
        });
    }
    let label = (cms.session.client)()
        .read::<Value>(
            "group.get",
            &json!({"network_id":cms.network,"group_id":group}),
        )
        .await?
        .output;
    let label = label["name"]
        .as_str()
        .or_else(|| label["group"]["name"].as_str())
        .unwrap_or("place")
        .to_owned();
    if let Some((network, _, payload)) = known.first() {
        let route = route_name(&label, &|name| payload["routes"].get(name).is_some());
        let changes = cms
            .pages("draft.diff", json!({"draft_id":record.draft}))
            .await?;
        let added = !changes.iter().any(|row| row["id"] == *network);
        let receipt = cms
            .write(
                "draft.patch",
                json!({"draft_id":record.draft,"expected":record.expected,"id":network,
                    "edits":[{"path":child("/routes", &route),"value":group}]}),
            )
            .await?;
        receive(record, &receipt, added)?;
        return Ok(Made::Route {
            group,
            network: network.clone(),
            route,
        });
    }
    let route = route_name(&label, &|_| false);
    let network = add(
        cms,
        record,
        SETTINGS,
        Name::Plain("network"),
        json!({"routes":{(route.clone()):group}}),
    )
    .await?;
    Ok(Made::Route {
        group,
        network,
        route,
    })
}

async fn entry(cms: Cms, record: &mut Record, wish: String) -> Result<Made, ApiError> {
    let (family, name) = wished_entry(&wish)
        .ok_or_else(|| ApiError::new(ErrorCode::InvalidInput, "Choose an item again."))?;
    let mut payload = kinds::start(family, name)
        .or_else(|| file_entry(family, name))
        .ok_or_else(|| ApiError::new(ErrorCode::InvalidInput, "Make this in Content first."))?;
    let name = if let Some((material, _)) = icon_parts(&wish) {
        payload["material"] = json!(format!("minecraft:{material}"));
        Name::Icon(name)
    } else {
        Name::Plain(label(family, name))
    };
    // An item's display name is literal, even if it looks like a wish.
    if family != "atoll.item" {
        while let Some(made) = Box::pin(next(cms, record, &payload)).await? {
            made.fill(&mut payload);
        }
    }
    let id = add(cms, record, family, name, payload).await?;
    Ok(Made::Entry { wish, id })
}

#[derive(Clone, Copy)]
enum Name<'a> {
    Plain(&'a str),
    Icon(&'a str),
}

impl Name<'_> {
    fn key(self, parent: &str) -> String {
        match self {
            Self::Plain(name) => super::entry_key(name),
            Self::Icon(name) => {
                // A compass for a second menu must never open the first.
                let key = super::entry_key(name);
                let leaf = key.split_once(':').map_or(key.as_str(), |(_, leaf)| leaf);
                let scoped = format!("{parent}/icons/{leaf}");
                if scoped.len() <= 250 {
                    scoped
                } else {
                    format!(
                        "studio:icon_{}",
                        &blake3::hash(scoped.as_bytes()).to_hex()[..24]
                    )
                }
            }
        }
    }
}

fn pending_icon<'a>(changes: &'a [Value], key: &str, version: u64) -> Option<&'a str> {
    changes.iter().find_map(|row| {
        let after = &row["after"];
        if row["before"].is_null()
            && after["key"] == key
            && after["schema"] == "atoll.item"
            && after["schema_version"] == version
            && after["tombstone"] == false
        {
            row["id"].as_str()
        } else {
            None
        }
    })
}

fn same_icon(saved: &Value, key: &str, payload: &Value) -> bool {
    saved["key"] == key && saved["parent"].is_null() && &saved["payload"] == payload
}

/// A lost response or a reload can leave a completed child in this draft.
/// Only recover a new icon whose full payload still matches. Never reuse
/// a published item or silently replace someone's edits.
async fn recover_icon(
    cms: Cms,
    record: &mut Record,
    key: &str,
    version: u64,
    payload: &Value,
) -> Result<Option<String>, ApiError> {
    let changes = cms
        .pages("draft.diff", json!({"draft_id":record.draft}))
        .await?;
    let Some(id) = pending_icon(&changes, key, version) else {
        return Ok(None);
    };
    let saved = cms
        .read("draft.entry", json!({"draft_id":record.draft,"id":id}))
        .await?;
    if same_icon(&saved, key, payload) {
        record.changes = changes.len();
        return Ok(Some(id.to_owned()));
    }
    Ok(None)
}

async fn add(
    cms: Cms,
    record: &mut Record,
    family: &str,
    name: Name<'_>,
    payload: Value,
) -> Result<String, ApiError> {
    let version = cms
        .pages("schema.list", json!({}))
        .await?
        .iter()
        .filter(|row| row["schema"] == family)
        .filter_map(|row| row["version"].as_u64())
        .max()
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "This type is not installed."))?;
    // The parent has not been added yet. Reserve its key while saving
    // items, models and sounds that can have the same name.
    for key in candidate_keys(name, &record.key) {
        let result = cms
            .write(
                "draft.add",
                json!({"draft_id":record.draft,"expected":record.expected,"key":key,
                    "schema":family,"version":version,"payload":payload}),
            )
            .await;
        match result {
            Ok(receipt) => {
                receive(record, &receipt, true)?;
                return Ok(text(&receipt["entry_id"]));
            }
            Err(error)
                if error.code == ErrorCode::Conflict
                    && error.message.to_lowercase().contains("key") =>
            {
                if matches!(name, Name::Icon(_))
                    && let Some(id) = recover_icon(cms, record, &key, version, &payload).await?
                {
                    return Ok(id);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(ApiError::new(
        ErrorCode::Conflict,
        "This key is in use. Choose another one.",
    ))
}

fn candidate_keys(name: Name<'_>, reserved: &str) -> impl Iterator<Item = String> + use<> {
    let base = name.key(reserved);
    let reserved = reserved.to_owned();
    (1..=31)
        .map(move |n| {
            if n == 1 {
                base.clone()
            } else {
                format!("{base}_{n}")
            }
        })
        .filter(move |key| key != &reserved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_choice_keeps_its_revision_and_shows_just_its_name() {
        let file = json!({"path":"studio:models/fire.fly.bbmodel","hash":"a".repeat(64)});
        let choice = from_file("atoll.rig", &file).unwrap();
        let (family, name) = wished_entry(&choice).unwrap();
        assert_eq!(label(family, name), "fire.fly");
        assert_eq!(file_entry(family, name), Some(json!({"model":file})));
        assert!(file_entry(family, "an ordinary name").is_none());
    }

    #[test]
    fn the_first_item_cannot_take_the_key_of_its_menu_or_kit() {
        let keys = candidate_keys(Name::Plain("Games"), "studio:games")
            .take(2)
            .collect::<Vec<_>>();
        assert_eq!(keys, ["studio:games_2", "studio:games_3"]);
        let keys = candidate_keys(Name::Plain("Games"), "studio:games_2")
            .take(2)
            .collect::<Vec<_>>();
        assert_eq!(keys, ["studio:games", "studio:games_3"]);
    }

    #[test]
    fn retry_recognises_only_a_new_icon_of_this_menu_and_version() {
        let compass = Name::Icon("Game compass");
        let key = compass.key("studio:games");
        assert_eq!(key, "studio:games/icons/game_compass");
        assert_ne!(key, compass.key("studio:more_games"));
        let mut changes = [json!({"id":"compass","before":null,"after":{
            "key":key,"schema":"atoll.item","schema_version":1,"tombstone":false
        }})];
        assert_eq!(pending_icon(&changes, &key, 1), Some("compass"));
        assert_eq!(pending_icon(&changes, &key, 2), None);
        assert_eq!(
            pending_icon(&changes, "studio:more_games/icons/game_compass", 1),
            None
        );
        changes[0]["before"] = json!({"revision":1});
        assert_eq!(pending_icon(&changes, &key, 1), None);
        let payload = json!({"material":"minecraft:compass"});
        let mut saved = json!({"key":key,"parent":null,"payload":payload});
        assert!(same_icon(&saved, &key, &payload));
        saved["payload"]["material"] = json!("minecraft:clock");
        assert!(!same_icon(&saved, &key, &payload));
    }

    #[test]
    fn a_wish_becomes_the_real_thing_everywhere_and_nothing_else_changes() {
        let mut action = json!({"kind":"transfer"});
        for (field, value) in server("grp_lobby") {
            action[field] = value;
        }
        let mut payload = json!({"lines":[{"packaged":"new: things"}],"on_click":action,
            "destination":{"network":"server:grp_lobby","route":"server:grp_lobby"},
            "slots":[{"item":new_entry("atoll.item","Coin: gold")}]});
        assert_eq!(
            find(&payload["on_click"]),
            Some(Wish::Server("grp_lobby".into()))
        );
        Made::Route {
            group: "grp_lobby".into(),
            network: "cnt_1".into(),
            route: "lobby".into(),
        }
        .fill(&mut payload);
        assert_eq!(
            payload["on_click"],
            json!({"kind":"transfer","network":"cnt_1","route":"lobby"})
        );
        assert_eq!(
            payload["destination"],
            json!({"network":"cnt_1","route":"lobby"})
        );
        let wish = Wish::Entry(new_entry("atoll.item", "Coin: gold"));
        assert_eq!(find(&payload), Some(wish));
        Made::Entry {
            wish: new_entry("atoll.item", "Coin: gold"),
            id: "cnt_2".into(),
        }
        .fill(&mut payload);
        assert_eq!(payload["slots"][0]["item"], "cnt_2");
        assert_eq!(payload["lines"][0]["packaged"], "new: things");
        assert_eq!(find(&payload), None);
    }

    #[test]
    fn a_game_name_that_looks_like_a_reference_stays_literal() {
        let wish = new_entry("atoll.item", "Sky");
        let mut label = kinds::text(&wish);
        assert_eq!(find(&label), None);
        Made::Entry {
            wish: wish.clone(),
            id: "made".into(),
        }
        .fill(&mut label);
        assert_eq!(label, kinds::text(&wish));
    }

    #[test]
    fn a_compass_and_a_game_with_the_same_name_keep_their_own_items() {
        let compass = icon("compass", "Sky: high");
        let game = icon("leather_boots", "Sky: high");
        assert_eq!(wished_entry(&game), Some(("atoll.item", "Sky: high")));
        let mut value = json!([compass, game, "icon:compass:Sky: high"]);
        Made::Entry {
            wish: compass,
            id: "opener".into(),
        }
        .fill(&mut value);
        assert_eq!(value, json!(["opener", game, "icon:compass:Sky: high"]));
        assert_eq!(find(&value), Some(Wish::Entry(game)));
    }

    #[test]
    fn a_route_is_found_before_one_is_made_and_never_overwrites_another() {
        let settings = [
            (
                "cnt_1".to_owned(),
                true,
                json!({"routes":{"lobby":"grp_1"}}),
            ),
            (
                "cnt_2".to_owned(),
                false,
                json!({"routes":{"arena":"grp_2"}}),
            ),
        ];
        assert_eq!(
            existing(&settings, "grp_2"),
            Some(("cnt_2".into(), "arena".into()))
        );
        assert_eq!(existing(&settings, "grp_3"), None);
        let taken = |name: &str| name == "ghost_house";
        assert_eq!(route_name("Ghost House", &taken), "ghost_house_2");
        assert_eq!(route_name("空", &|_| false), "place");
    }
}
