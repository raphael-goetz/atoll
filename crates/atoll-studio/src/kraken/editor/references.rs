//! What every reference of the built-in kinds points at, in one place. The
//! type itself only says "an ID". The host checks the family when it saves, so
//! a test compares this table with the types and with that check.

use std::collections::BTreeSet;

use serde_json::Value;

/// Paths use `*` for a place in a list or a name in a map.
const TABLE: &[(&str, &str, &str)] = &[
    ("atoll.kit", "/entries/*/item", "atoll.item"),
    ("atoll.kit", "/entries/*/places", "atoll.block"),
    ("atoll.reward", "/grants/*/item", "atoll.item"),
    ("atoll.reward", "/grants/*/places", "atoll.block"),
    ("atoll.menu", "/opened_by/*", "atoll.item"),
    ("atoll.menu", "/pages/*/background/font", "atoll.font"),
    ("atoll.menu", "/pages/*/slots/*/item", "atoll.item"),
    ("atoll.hologram", "/destination/network", SETTINGS),
    ("atoll.furniture", "/item", "atoll.item"),
    ("atoll.item", "/components/use_remainder", "atoll.item"),
    ("atoll.item", "/components/equippable/sound", "atoll.sound"),
    ("atoll.item", "/display_name/*/font", "atoll.font"),
    ("atoll.item", "/lore/*/*/font", "atoll.font"),
    (
        "atoll.item",
        "/translations/*/display_name/*/font",
        "atoll.font",
    ),
    ("atoll.item", "/translations/*/lore/*/*/font", "atoll.font"),
    ("atoll.block", "/item", "atoll.item"),
    ("atoll.block", "/drops/*/item", "atoll.item"),
    ("atoll.block", "/sounds/place", "atoll.sound"),
    ("atoll.block", "/sounds/break_sound", "atoll.sound"),
    ("atoll.block", "/sounds/step", "atoll.sound"),
    ("atoll.block", "/sounds/hit", "atoll.sound"),
    ("atoll.block", "/sounds/interact", "atoll.sound"),
    ("atoll.block", "/sounds/fall", "atoll.sound"),
    ("atoll.hud", "/layers/*/glyph/font", "atoll.font"),
    ("atoll.hud", "/elements/*/parts/*/glyph/font", "atoll.font"),
    ("atoll.hud", "/elements/*/parts/*/filled/font", "atoll.font"),
    ("atoll.hud", "/elements/*/parts/*/empty/font", "atoll.font"),
    ("atoll.mob", "/model", "atoll.rig"),
    ("atoll.mob", "/drops/*/item", "atoll.item"),
    ("atoll.sound", "/variants/*/source/sound", "atoll.sound"),
    ("atoll.sound_emitter", "/sound", "atoll.sound"),
    ("atoll.scene", "/tracks/*/actor/id", SIBLING),
    ("atoll.scene", "/tracks/*/cues/*/value", "atoll.sound"),
    ("atoll.scene", "/tracks/*/cues/*/value/*/item", "atoll.item"),
    ("atoll.scene", "/tracks/*/cues/*/value/*/font", "atoll.font"),
    (
        "atoll.network_settings",
        "/maintenance/message",
        "atoll.message",
    ),
    ("atoll.game", "/map/id", "atoll.map"),
    ("atoll.game", "/dependencies/*/id", SIBLING),
    ("atoll.game", "/loot_tables/*/*/item", "atoll.item"),
    ("atoll.game", "/settings/*", SETTING),
    ("atoll.game", "/settings_schema/*/default", SETTING),
];

/// Where a kind holds an action. Every action has the same references.
const ACTIONS: &[(&str, &str)] = &[
    ("atoll.menu", "/pages/*/slots/*/action"),
    ("atoll.npc", "/on_click"),
    ("atoll.npc", "/dialogue/*/choices/*/action"),
    ("atoll.hologram", "/on_click"),
    ("atoll.furniture", "/on_use"),
];

const ACTION_TARGETS: &[(&str, &str)] = &[
    ("menu", "atoll.menu"),
    ("kit", "atoll.kit"),
    ("reward", "atoll.reward"),
    ("game", "atoll.game"),
    ("network", SETTINGS),
    ("entry", NAMED),
    ("place", OPEN),
];

pub(super) const SETTINGS: &str = "atoll.network_settings";
/// The field `kind` beside the ID names the family.
const SIBLING: &str = "kind";
/// The game's own declaration of the setting names the family.
const SETTING: &str = "setting";
/// The field `family` beside the ID names it. A part can bring any family.
const NAMED: &str = "family";
/// Nothing in this document names the family. The addressed entry has to
/// refer to the same place.
const OPEN: &str = "";

pub(super) fn matches(pattern: &str, path: &str) -> bool {
    let mut path = path.split('/');
    pattern
        .split('/')
        .all(|part| path.next().is_some_and(|name| part == "*" || part == name))
        && path.next().is_none()
}

/// Declared references cross array members only. A pointer to a list of IDs
/// also supplies the family for each of its direct members.
pub(super) fn declared<'a>(references: &'a Value, path: &str, payload: &Value) -> Option<&'a str> {
    let matches_path = |pattern: &str| {
        let mut current = payload;
        let mut actual = path.split('/').skip(1);
        for expected in pattern.split('/').skip(1) {
            let Some(name) = actual.next() else {
                return false;
            };
            if expected == "*" {
                if !current.is_array() || name.parse::<usize>().is_err() {
                    return false;
                }
            } else if expected != name {
                return false;
            }
            current = current.pointer(&format!("/{name}")).unwrap_or(&Value::Null);
        }
        match actual.next() {
            None => true,
            Some(index) => {
                current.is_array() && index.parse::<usize>().is_ok() && actual.next().is_none()
            }
        }
    };
    references.get(path).and_then(Value::as_str).or_else(|| {
        references
            .as_object()?
            .iter()
            .find(|(pattern, _)| matches_path(pattern))
            .and_then(|(_, family)| family.as_str())
    })
}

/// A game names its dependency families and typed setting targets itself.
pub(super) fn game_families(payload: &Value) -> impl Iterator<Item = &str> {
    let dependencies = payload["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["kind"].as_str());
    let settings = payload["settings_schema"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, field)| field["target"].as_str());
    dependencies.chain(settings)
}

fn rows(schema: &str) -> impl Iterator<Item = (String, &'static str)> {
    let direct = TABLE
        .iter()
        .filter(move |row| row.0 == schema)
        .map(|row| (row.1.to_owned(), row.2));
    let actions = ACTIONS.iter().filter(move |row| row.0 == schema);
    direct.chain(actions.flat_map(|(_, at)| {
        ACTION_TARGETS
            .iter()
            .map(move |(field, family)| (format!("{at}/{field}"), *family))
    }))
}

/// The family an ID at this place has to belong to.
pub(super) fn family(schema: &str, path: &str, payload: &Value) -> Option<String> {
    let (_, family) = rows(schema).find(|(pattern, _)| matches(pattern, path))?;
    match family {
        SIBLING => {
            let parent = path.rsplit_once('/')?.0;
            let kind = payload.pointer(parent)?["kind"].as_str()?;
            Some(if schema == "atoll.scene" {
                format!("atoll.{kind}")
            } else {
                kind.to_owned()
            })
        }
        SETTING => {
            let name = path.split('/').nth(2)?;
            let target = payload
                .pointer(&format!("/settings_schema/{name}"))?
                .get("target")?;
            Some(target.as_str()?.to_owned())
        }
        NAMED => {
            let parent = path.rsplit_once('/')?.0;
            let family = payload.pointer(parent)?["family"].as_str()?;
            (!family.is_empty()).then(|| family.to_owned())
        }
        OPEN => None,
        // A scene has the same field for poses, clip names and sounds.
        _ if schema == "atoll.scene" && path.ends_with("/value") => {
            let track = path.split('/').nth(2)?;
            (payload.pointer(&format!("/tracks/{track}"))?["kind"] == "sound")
                .then(|| family.to_owned())
        }
        // A sound of the game itself is an object with a name, not an ID.
        _ if schema == "atoll.sound_emitter" => {
            (!payload["sound"].is_object()).then(|| family.to_owned())
        }
        _ => Some(family.to_owned()),
    }
}

/// Whether a click on this kind can do something with an entry of a part.
pub(super) fn acts(schema: &str) -> bool {
    ACTIONS.iter().any(|row| row.0 == schema)
}

/// Families that the actions in this document address already.
pub(super) fn addressed<'a>(document: &'a Value, found: &mut BTreeSet<&'a str>) {
    match document {
        Value::Array(rows) => rows.iter().for_each(|row| addressed(row, found)),
        Value::Object(fields) => {
            if document["kind"] == "interact" {
                found.extend(document["family"].as_str());
            }
            fields.values().for_each(|field| addressed(field, found));
        }
        _ => {}
    }
}

/// Families to read before a person can choose anything in this kind.
pub(super) fn families(schema: &str) -> Vec<&'static str> {
    let mut all = rows(schema)
        .map(|(_, family)| family)
        .filter(|family| !matches!(*family, SIBLING | SETTING | NAMED | OPEN))
        .collect::<Vec<_>>();
    if schema == "atoll.scene" {
        all.extend(["atoll.mob", "atoll.npc", "atoll.rig"]);
    }
    all.sort_unstable();
    all.dedup();
    all
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use atoll_kraken::{Schema, builtin::BindingCatalog, builtin::validation};
    use atoll_types::ContentId;
    use serde_json::json;

    use super::*;

    /// Every place of a type that holds the ID of another entry.
    fn ids(root: &Value, node: &Value, path: &str, depth: usize, out: &mut BTreeSet<String>) {
        assert!(depth < 32, "{path} is deeper than this test walks");
        let node = node["$ref"]
            .as_str()
            .and_then(|at| root.pointer(at.trim_start_matches('#')))
            .unwrap_or(node);
        if node["pattern"]
            .as_str()
            .is_some_and(|p| p.starts_with("^cnt_"))
        {
            out.insert(path.to_owned());
        }
        for branch in ["anyOf", "oneOf", "allOf"] {
            for node in node[branch].as_array().into_iter().flatten() {
                ids(root, node, path, depth + 1, out);
            }
        }
        for (name, field) in node["properties"].as_object().into_iter().flatten() {
            ids(root, field, &format!("{path}/{name}"), depth + 1, out);
        }
        for inner in ["items", "additionalProperties"] {
            if node[inner].is_object() {
                ids(root, &node[inner], &format!("{path}/*"), depth + 1, out);
            }
        }
    }

    #[test]
    fn the_table_names_every_reference_of_every_built_in_kind_and_no_other() {
        for schema in BindingCatalog::default().schemas() {
            let mut found = BTreeSet::new();
            ids(&schema.json_schema, &schema.json_schema, "", 0, &mut found);
            let known = rows(&schema.id)
                .map(|(path, _)| path)
                .collect::<BTreeSet<_>>();
            assert_eq!(found, known, "references of {}", schema.id);
        }
    }

    fn schema(id: &str) -> Schema {
        BindingCatalog::default()
            .schemas()
            .into_iter()
            .find(|schema| schema.id == id)
            .unwrap_or_else(|| panic!("no built-in kind {id}"))
    }

    #[test]
    fn the_host_expects_the_same_families() {
        let text = json!({"translations":{"en":"Hi"},"packaged":"Hi"});
        let locales = json!({"network_default":"en","required":["en"]});
        let mut targets = validation::Targets::new();
        let mut entry = |family: &str, payload: Value| {
            let id = ContentId::generate();
            targets.insert(
                id,
                validation::Target {
                    schema: family.into(),
                    schema_version: 1,
                    revision: 1,
                    payload,
                },
            );
            json!(id)
        };
        let routes = json!({"routes":{"go":atoll_types::GroupId::generate()}});
        let file = json!({"path":"demo:textures/font/a.png","hash":"a".repeat(64)});
        let glyphs = json!({"glyphs":{"a":{"kind":"bitmap","source":file,"height":8,"ascent":7}}});
        // An event needs a whole game to exist. The table's other test and
        // the path of its field cover it.
        let actions = [
            json!({"kind":"open_menu","menu":entry("atoll.menu",Value::Null)}),
            json!({"kind":"give_kit","kit":entry("atoll.kit",Value::Null)}),
            json!({"kind":"give_reward","reward":entry("atoll.reward",Value::Null)}),
            json!({"kind":"transfer","network":entry(SETTINGS,routes),"route":"go"}),
            json!({"kind":"interact","family":"trail.quest","action":"accept",
                "entry":entry("trail.quest",Value::Null)}),
        ];
        let item = entry(
            "atoll.item",
            json!({"material":"minecraft:paper","display_name":[{"text":"Paper"}]}),
        );
        let font = entry("atoll.font", glyphs);
        let kit = atoll_kraken::builtin::KitEntryId::generate();
        let mut samples = BTreeMap::from([(
            "atoll.kit",
            vec![json!({"inventory_slots":36,"entries":[
                {"id":kit,"slot":0,"item":item,"quantity":1,"places":null}]})],
        )]);
        for action in &actions {
            let choices = json!([{"label":text,"next":null,"action":action}]);
            samples.entry("atoll.npc").or_default().push(json!({
                "locales":locales,"name":text,"skin":null,"on_click":action,
                "dialogue":[{"id":"a","text":text,"choices":choices}]
            }));
            samples.entry("atoll.hologram").or_default().push(json!({
                "locales":locales,"lines":[text],"on_click":action
            }));
            samples.entry("atoll.menu").or_default().push(json!({
                "locales":locales,"opened_by":[item],
                "pages":[{"title":text,"rows":1,"background":{"font":font,"glyph":"a"},
                    "slots":[{"index":0,"item":item,"label":text,"action":action}]}]
            }));
        }
        for (id, payloads) in samples {
            let schema = schema(id);
            for payload in payloads {
                let edges = validation::check(&schema, &payload, &targets, &|_| true)
                    .unwrap_or_else(|problem| panic!("{id}: {problem:?}"));
                assert!(!edges.is_empty(), "{id}");
                for edge in edges {
                    assert_eq!(
                        family(id, &edge.path, &payload).as_deref(),
                        Some(edge.schema.as_str()),
                        "{id}{}",
                        edge.path
                    );
                }
            }
        }
    }

    #[test]
    fn declared_references_follow_nested_arrays_and_escaped_properties_only() {
        let refs = json!({"/steps/*/a~1b/*/maps":"atoll.map", "/steps/*/id":"game.place"});
        let payload = json!({"steps":[{"a/b":[{"maps":["one","two"]}],"id":"start"}]});
        assert_eq!(
            declared(&refs, "/steps/0/a~1b/0/maps/1", &payload),
            Some("atoll.map")
        );
        assert_eq!(declared(&refs, "/steps/0/id", &payload), Some("game.place"));
        assert_eq!(declared(&refs, "/steps/0/id/0", &payload), None);
        assert_eq!(
            declared(&refs, "/steps/0/id", &json!({"steps":{"0":{"id":"x"}}})),
            None
        );
    }

    #[test]
    fn a_kind_beside_the_id_decides_where_the_type_leaves_it_open() {
        let scene = json!({"tracks":[
            {"kind":"actor","actor":{"kind":"mob","id":"x"},"cues":[{"tick":0,"value":"walk"}]},
            {"kind":"sound","cues":[{"tick":0,"value":"x"}]}
        ]});
        let at = |path| family("atoll.scene", path, &scene);
        assert_eq!(at("/tracks/0/actor/id").as_deref(), Some("atoll.mob"));
        assert_eq!(at("/tracks/0/cues/0/value"), None);
        assert_eq!(at("/tracks/1/cues/0/value").as_deref(), Some("atoll.sound"));
        let game = json!({"dependencies":[{"id":"x","kind":"custom.board"}],
            "settings_schema":{"start_kit":{"kind":"reference","target":"atoll.kit"},"seats":{"kind":"integer"}}});
        let at = |path| family("atoll.game", path, &game);
        assert_eq!(
            game_families(&game).collect::<Vec<_>>(),
            ["custom.board", "atoll.kit"]
        );
        assert_eq!(at("/dependencies/0/id").as_deref(), Some("custom.board"));
        assert_eq!(at("/settings/start_kit").as_deref(), Some("atoll.kit"));
        assert_eq!(at("/settings/seats"), None);
        let npc = json!({"on_click":{"kind":"interact","family":"trail.quest","entry":"x",
            "action":"accept","place":"y"},"dialogue":[]});
        let at = |path| family("atoll.npc", path, &npc);
        assert_eq!(at("/on_click/entry").as_deref(), Some("trail.quest"));
        assert_eq!(at("/on_click/place"), None);
        let mut found = BTreeSet::new();
        addressed(&npc, &mut found);
        assert_eq!(found, BTreeSet::from(["trail.quest"]));
        assert!(acts("atoll.npc") && !acts("atoll.kit"));
    }
}
