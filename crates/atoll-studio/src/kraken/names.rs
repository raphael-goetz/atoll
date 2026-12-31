//! Labels for the types installed on this network. A type of a part goes by its
//! last word, unless a built-in type has that name already.

use serde_json::Value;

const KINDS: &[(&str, &str, &str)] = &[
    ("atoll.item", "item", "Items"),
    ("atoll.block", "block", "Blocks"),
    ("atoll.mob", "mob", "Mobs"),
    ("atoll.furniture", "furniture", "Furniture"),
    ("atoll.rig", "model", "Models"),
    ("atoll.sound", "sound", "Sounds"),
    ("atoll.font", "font", "Fonts"),
    ("atoll.message", "text", "Texts"),
    ("atoll.scene", "scene", "Scenes"),
    ("atoll.hud", "heads-up display", "Heads-up displays"),
    ("atoll.menu", "menu", "Menus"),
    ("atoll.game", "game rule", "Game rules"),
    ("atoll.npc", "NPC", "NPCs"),
    ("atoll.hologram", "hologram", "Holograms"),
    ("atoll.kit", "kit", "Kits"),
    ("atoll.reward", "reward", "Rewards"),
    ("atoll.map", "map", "Maps"),
    ("atoll.sidebar", "sidebar", "Sidebars"),
    ("atoll.tab_list", "player list", "Player lists"),
    ("atoll.motd", "server greeting", "Server greetings"),
    ("atoll.server_list", "server listing", "Server listings"),
    (
        "atoll.sound_emitter",
        "sound in a place",
        "Sounds in places",
    ),
    (
        "atoll.network_settings",
        "network setting",
        "Network settings",
    ),
];

pub(super) fn rank(schema: &str) -> usize {
    KINDS
        .iter()
        .position(|k| k.0 == schema)
        .unwrap_or(KINDS.len())
}

pub(super) fn built_in(schema: &str) -> bool {
    rank(schema) < KINDS.len()
}

/// Whether Atoll brings a type that this network does not have. A menu that
/// shows a list needs a newer version of a type that older networks have.
pub(super) fn incomplete(
    families: &std::collections::BTreeMap<String, std::collections::BTreeSet<u32>>,
) -> bool {
    let menus = families.get("atoll.menu").and_then(|all| all.last());
    KINDS.iter().any(|(id, _, _)| !families.contains_key(*id))
        || menus.is_some_and(|newest| *newest < super::editor::kinds::menu::rows::VERSION)
}

/// The word of a part's type without the family in front of it.
fn own(schema: &str) -> Option<String> {
    let (_, name) = schema.split_once('.')?;
    let taken = KINDS
        .iter()
        .any(|kind| kind.0.strip_prefix("atoll.") == Some(name));
    (!taken).then(|| words(name))
}

pub(super) fn kind_name(schema: &str) -> String {
    let shared = crate::words::entry(schema);
    if shared != schema && built_in(schema) {
        return shared.to_lowercase();
    }
    match KINDS.get(rank(schema)) {
        Some(kind) => kind.1.into(),
        None => own(schema).map_or_else(|| words(schema), |name| name.to_lowercase()),
    }
}

pub(super) fn plural(schema: &str) -> String {
    if let Some(kind) = KINDS.get(rank(schema)) {
        return kind.2.into();
    }
    let Some(name) = own(schema) else {
        return words(schema);
    };
    if let Some(stem) = name.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        return format!("{stem}ies");
    }
    let hisses = ["s", "x", "z", "ch", "sh"]
        .iter()
        .any(|end| name.ends_with(end));
    format!("{name}{}", if hisses { "es" } else { "s" })
}

/// Game scaffolds reserve `games:<game>/kit/<team>`. A kit has no separate
/// display name, so read its team from the path, never from an item's name.
pub(super) fn game_path(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix("games:")?.split_once('/')
}

pub(crate) fn words(key: &str) -> String {
    if let Some((_, path)) = game_path(key)
        && let Some(item) = path.strip_prefix("item/")
        && let Some(material) = item.split('/').next().filter(|s| !s.is_empty())
    {
        return words(material);
    }
    if let Some((_, path)) = game_path(key)
        && let Some(team) = path.strip_prefix("kit/")
        && !team.is_empty()
        && !team.contains('/')
    {
        return format!("{} kit", words(team));
    }
    // Lobby keys encode the template as a lower-case storage ID. Keep
    // the authored part, including numbers such as the index of a grave.
    let path = key.split_once(':').map_or(key, |(_, path)| path);
    let path = match path.split_once('/') {
        Some(("sound", name)) if !name.is_empty() => name,
        Some((template, name))
            if !name.is_empty()
                && template.strip_prefix("tpl_").is_some_and(|id| {
                    id.len() == 26 && id.bytes().all(|b| b.is_ascii_alphanumeric())
                }) =>
        {
            name
        }
        _ => path,
    };
    let joined = path
        .split(['_', '-', '.', '/'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Untitled".into(),
    }
}

fn literal(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(runs) => runs.iter().map(literal).collect(),
        Value::Object(_) => {
            let mut line = value["text"]
                .as_str()
                .or_else(|| value["packaged"].as_str())
                .unwrap_or_default()
                .to_owned();
            if let Some(extra) = value.get("extra") {
                line += &literal(extra);
            }
            line
        }
        _ => String::new(),
    }
}

pub(super) fn title(key: &str, payload: &Value) -> String {
    ["display_name", "name", "title"]
        .iter()
        .map(|&field| literal(&payload[field]).trim().to_owned())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| words(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prefer_readable_names_and_join_formatted_runs() {
        let item = json!({"display_name":[{"text":"Moon ","bold":true},{"text":"blade","extra":[{"text":"!"}]}]});
        assert_eq!(title("hub:rare_sword", &item), "Moon blade!");
        assert_eq!(
            title("hub:rare_sword", &json!({"display_name":" "})),
            "Rare sword"
        );
        assert_eq!(
            title("hub:night/old-lantern", &Value::Null),
            "Night old lantern"
        );
        assert_eq!(plural("atoll.rig"), "Models");
        assert_eq!(plural("story.item"), "Story item");
        assert_eq!(kind_name("reef.daily_quest"), "daily quest");
        for (schema, many) in [
            ("reef.quest", "Quests"),
            ("reef.party", "Parties"),
            ("reef.wish", "Wishes"),
        ] {
            assert_eq!(plural(schema), many);
        }
    }

    #[test]
    fn generated_lobby_and_sound_keys_keep_only_the_human_name() {
        let template = atoll_types::TemplateId::generate()
            .to_string()
            .to_ascii_lowercase();
        assert_eq!(words(&format!("lobbies:{template}/creak")), "Creak");
        assert_eq!(words(&format!("lobbies:{template}/grave_3")), "Grave 3");
        assert_eq!(words("manor:sound/music_box"), "Music box");
        assert_eq!(words("manor:sound/breath"), "Breath");
        assert_eq!(words("hub:tpl_tools/workshop"), "Tpl tools workshop");
        assert_eq!(
            title("manor:sound/breath", &json!({"name":"A heavy breath"})),
            "A heavy breath"
        );
    }
}
