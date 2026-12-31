//! One editor per kind. A kind without one, and every type a network made
//! itself, opens as the form that its type describes. The same form stands
//! behind the technical details of a kind with an editor.
//!
//! See `docs/development/content-editors.md` for what a new editor has to do.

pub(in crate::kraken) mod block;
mod emitter;
mod font;
mod furniture;
mod game;
mod grid;
pub(super) mod hologram;
mod hud;
mod item;
mod joining;
mod kit;
pub(in crate::kraken) mod menu;
mod message;
mod mob;
mod network;
pub(super) mod npc;
mod players;
mod reward;
mod rig;
mod scene;
mod screen;
mod sidebar;
mod sound;
mod stack;
mod world;

pub(in crate::kraken) use emitter::{GAME_SOUNDS, game_sound};

use atoll_content::rich_text::Template;
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Record,
    fields::{Definition, Errors, Form},
    settle,
};

/// What an editor gets. It draws the picture and the controls. Saving,
/// keeping, undo, conflicts and technical details are around it.
#[derive(Clone, PartialEq)]
pub(super) struct Page {
    pub form: Form,
    pub saved: Record,
    /// The document as a save would store it now.
    pub payload: Value,
    pub version: u64,
    pub dirty: bool,
    pub writable: bool,
}

pub(super) struct Kind {
    pub schema: &'static str,
    pub page: fn(Page) -> Element,
    /// What the type alone does not say, in words a person can act on.
    pub check: fn(&Definition, &Value) -> Errors,
    /// What a person calls a place, if the names of the fields do not say it.
    pub name: fn(&Value, &str) -> Option<String>,
    /// Fields in the picture or beside it. `*` is any place in a list or any
    /// name. A path stands for everything below it.
    pub shown: &'static [&'static str],
    /// Fields under "More options".
    pub more: &'static [&'static str],
    /// Fields that only the form behind the technical details has.
    pub technical: &'static [&'static str],
}

pub(super) const KINDS: &[Kind] = &[
    item::KIND,
    npc::KIND,
    hologram::KIND,
    menu::KIND,
    kit::KIND,
    reward::KIND,
    sidebar::KIND,
    message::KIND,
    players::KIND,
    network::KIND,
    hud::KIND,
    font::KIND,
    game::KIND,
    joining::LISTING,
    joining::GREETING,
    mob::KIND,
    block::KIND,
    sound::KIND,
    emitter::KIND,
    furniture::KIND,
    rig::KIND,
    scene::KIND,
];

/// Built-in kinds whose editor is still to be made. They open as the form.
#[cfg(test)]
const WAITING: &[&str] = &[
    // Edited where they live, not here.
    "atoll.map",
];

pub(super) fn find(schema: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.schema == schema)
}

/// Fields that an editor leaves out for an entry of an older version.
const NEWER: &[(&str, &str)] = &[("atoll.menu", "list")];

/// The editor for this entry. An entry of an older version of its type can
/// miss fields that the editor writes, so it opens as the form.
pub(super) fn fitting(def: &Definition) -> Option<&'static Kind> {
    find(def.id()).filter(|kind| {
        let known = &def.schema["json_schema"]["properties"];
        [kind.shown, kind.more, kind.technical]
            .concat()
            .iter()
            .filter_map(|path| path.split('/').nth(1))
            .filter(|name| !NEWER.contains(&(kind.schema, name)))
            .all(|name| known.get(name).is_some())
    })
}

/// The start from a name, if this version of the type has all its fields.
pub(in crate::kraken) fn start_for(schema: &Value, name: &str) -> Option<Value> {
    let known = &schema["json_schema"]["properties"];
    let family = schema["id"].as_str()?;
    // The New dialog supplies the required choices after this step.
    let seed = match family {
        "atoll.mob" => Some(mob::start()),
        "atoll.block" => Some(block::start(name)),
        "atoll.sound" => Some(json!({"variants":[]})),
        "atoll.sound_emitter" => Some(emitter::start()),
        "atoll.furniture" => Some(furniture::start()),
        "atoll.rig" => Some(json!({"model":null,"textures":{}})),
        _ => start(family, name),
    };
    seed.filter(|payload| {
        payload
            .as_object()
            .is_some_and(|fields| fields.keys().all(|name| known.get(name).is_some()))
    })
}

/// What the New dialog asks besides the name, because the kind cannot exist
/// without it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::kraken) enum Need {
    /// A file of the library, bound at this path.
    File {
        path: &'static str,
        label: &'static str,
    },
    /// Another entry. `new` offers to make a plain one with the same name.
    Entry {
        family: &'static str,
        path: &'static str,
        label: &'static str,
        new: bool,
    },
    /// A server or a map.
    Place { path: &'static str },
}

pub(in crate::kraken) fn needs(schema: &str) -> &'static [Need] {
    const FIRST: &str = "First item in it";
    match schema {
        "atoll.menu" => &[Need::Entry {
            family: "atoll.item",
            path: "/pages/0/slots/0/item",
            label: FIRST,
            new: true,
        }],
        "atoll.kit" => &[Need::Entry {
            family: "atoll.item",
            path: "/entries/0/item",
            label: FIRST,
            new: true,
        }],
        "atoll.block" | "atoll.rig" => &[Need::File {
            path: "/model",
            label: "Model",
        }],
        "atoll.furniture" => &[
            Need::Entry {
                family: "atoll.item",
                path: "/item",
                label: "Item that places it",
                new: true,
            },
            Need::File {
                path: "/shape/model",
                label: "Model",
            },
        ],
        "atoll.mob" => &[Need::Entry {
            family: "atoll.rig",
            path: "/model",
            label: "Model",
            new: false,
        }],
        "atoll.sound" => &[Need::File {
            path: "/variants/0/source/asset",
            label: "Sound file",
        }],
        "atoll.font" => &[Need::File {
            path: "/glyphs/icon/source",
            label: "Picture",
        }],
        "atoll.sound_emitter" => &[
            Need::Entry {
                family: "atoll.sound",
                path: "/sound",
                label: "Which sound",
                new: false,
            },
            Need::Place { path: "/place" },
        ],
        _ => &[],
    }
}

/// Write a name into a text of the game without turning `<` into a tag.
pub(in crate::kraken) fn literal(name: &str) -> String {
    name.replace('\\', "\\\\")
        .replace('<', "\\<")
        .replace('>', "\\>")
}

/// One text in one language.
pub(super) fn text(words: &str) -> Value {
    json!({"translations":{"en":words},"packaged":words})
}

/// Titles and names of the game are one line of at most 270 pixels.
fn title(name: &str) -> String {
    limited_title(name, 270)
}

fn limited_title(name: &str, width: usize) -> String {
    let mut name = name.trim().to_owned();
    while exceeds(&literal(&name), width) {
        name.pop();
    }
    literal(name.trim())
}

/// The width and the length that a name, a title or an answer can have.
pub(super) fn too_wide(markup: &str) -> bool {
    exceeds(markup, 270)
}

fn exceeds(markup: &str, width: usize) -> bool {
    let Ok(template) = Template::parse(markup) else {
        return false;
    };
    template
        .render(&super::controls::text::samples(&template))
        .is_ok_and(|line| line.pixels > width || line.plain.encode_utf16().count() > 64)
}

/// A complete first version that the host accepts, made from a name alone.
/// `None` for a kind that needs a file or another choice.
pub(in crate::kraken) fn start(schema: &str, name: &str) -> Option<Value> {
    let locales = json!({"network_default":"en","required":["en"]});
    let words = text(&title(name));
    Some(match schema {
        "atoll.item" => json!({"material":"minecraft:paper","display_name":[{"text":name}]}),
        "atoll.scene" => scene::start(name),
        "atoll.menu" => json!({
            "locales":locales,
            "pages":[{"title":words,"rows":3,"background":null,"slots":[{
                // The middle of the second row.
                "index":13,"item":settle::new_entry("atoll.item",name),"label":words,"action":null
            }]}]
        }),
        "atoll.kit" => json!({"inventory_slots":36,"entries":[{
            "id":fresh_id("kitentry"),"slot":0,
            "item":settle::new_entry("atoll.item",name),"quantity":1,"places":null
        }]}),
        "atoll.reward" => json!({"grants":[reward::coins()]}),
        "atoll.npc" => json!({
            "locales":locales,"name":words,"skin":null,"slim":false,"follow_viewer":true,
            "view_range":48,"placements":[],"hidden":false,"on_click":null,
            "dialogue":[{"id":"hello","text":text("Hello!"),"choices":[]}]
        }),
        "atoll.hologram" => json!({
            "locales":locales,"lines":[words],"line_width":200,"view_range":48,
            "hidden":false,"follow_viewer":true,"on_click":null,"placements":[]
        }),
        "atoll.message" => json!({"locales":locales,"placeholders":{},"text":words}),
        "atoll.hud" => {
            let mut line = words;
            line["kind"] = json!("text");
            json!({"surface":"action_bar","width":182,"layers":[],
                "elements":[{"anchor":"center","x":0,"parts":[line]}]})
        }
        "atoll.tab_list" => json!({
            "locales":locales, "refresh_ticks":20, "header":words,
            "footer":text("Players online: <online:int>"),
            "name_format":text("<player>"), "sorting_groups":[]
        }),
        "atoll.sidebar" => json!({
            "locales":locales, "refresh_ticks":20, "title":text(&limited_title(name,192)),
            "lines":[{"text":text("Players online: <online:int>")}]
        }),
        _ => return None,
    })
}

/// Start texts with the name instead of nothing, also in kinds without a
/// start of their own.
pub(in crate::kraken) fn fill_texts(value: &mut Value, name: &str) {
    if value["translations"].is_object() && value["packaged"] == "" {
        *value = text(&title(name));
    } else if let Some(fields) = value.as_object_mut() {
        fields
            .values_mut()
            .for_each(|value| fill_texts(value, name));
    } else if let Some(rows) = value.as_array_mut() {
        rows.iter_mut().for_each(|value| fill_texts(value, name));
    }
}

/// An ID that only the program needs, such as `kitentry_…`. Never show it.
pub(in crate::kraken) fn fresh_id(prefix: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let mut id = format!("{prefix}_");
        for place in 0..26 {
            // The first digit of a ULID holds three bits.
            let choices = if place == 0 { 8. } else { 32. };
            let digit = (js_sys::Math::random() * choices) as usize;
            id.push(char::from(DIGITS[digit % DIGITS.len()]));
        }
        id
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let id = atoll_types::ContentId::generate().to_string();
        format!("{prefix}_{}", id.trim_start_matches("cnt_"))
    }
}

pub(super) fn no_check(_: &Definition, _: &Value) -> Errors {
    Errors::new()
}

pub(super) fn no_name(_: &Value, _: &str) -> Option<String> {
    None
}

/// A picture for an entry that has none of its own.
pub(in crate::kraken) fn glyph(schema: &str) -> atoll_ui::Glyph {
    use atoll_ui::Glyph;
    match schema {
        "atoll.menu" => Glyph::Menu,
        "atoll.npc" | "atoll.mob" => Glyph::Person,
        "atoll.hologram" | "atoll.message" => Glyph::Chat,
        "atoll.sound" | "atoll.sound_emitter" | "atoll.scene" => Glyph::Play,
        "atoll.map" => Glyph::Map,
        _ => Glyph::Box,
    }
}

/// Every place of a type that holds a value, for the test below and for the
/// tests of an editor.
#[cfg(test)]
pub(super) fn leaves(root: &Value) -> std::collections::BTreeSet<String> {
    fn walk(root: &Value, node: &Value, path: &str, depth: usize, out: &mut Vec<String>) {
        assert!(depth < 40, "{path} is deeper than this test walks");
        let node = node["$ref"]
            .as_str()
            .and_then(|at| root.pointer(at.trim_start_matches('#')))
            .unwrap_or(node);
        let mut inner = false;
        for branch in ["anyOf", "oneOf", "allOf"] {
            for branch in node[branch].as_array().into_iter().flatten() {
                if branch["type"] != "null" {
                    inner = true;
                    walk(root, branch, path, depth + 1, out);
                }
            }
        }
        for (name, field) in node["properties"].as_object().into_iter().flatten() {
            inner = true;
            walk(root, field, &format!("{path}/{name}"), depth + 1, out);
        }
        for rows in ["items", "additionalProperties"] {
            if node[rows].is_object() {
                inner = true;
                walk(root, &node[rows], &format!("{path}/*"), depth + 1, out);
            }
        }
        if !inner {
            out.push(path.to_owned());
        }
    }
    let mut out = Vec::new();
    walk(root, root, "", 0, &mut out);
    out.into_iter().collect()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeSet;

    use atoll_kraken::builtin::{BindingCatalog, validation};

    use super::*;

    fn covers(pattern: &str, path: &str) -> bool {
        let mut path = path.split('/');
        pattern
            .split('/')
            .all(|part| path.next().is_some_and(|name| part == name))
    }

    /// A new field of a type has to get a place in its editor.
    #[test]
    fn no_field_of_a_built_in_kind_is_lost() {
        let mut waiting = BTreeSet::new();
        for schema in BindingCatalog::default().schemas() {
            let Some(kind) = find(&schema.id) else {
                waiting.insert(schema.id);
                continue;
            };
            let fields = leaves(&schema.json_schema);
            let places = [kind.shown, kind.more, kind.technical].concat();
            for field in &fields {
                assert!(
                    places.iter().any(|place| covers(place, field)),
                    "{}{field} has no place in its editor",
                    schema.id
                );
            }
            for place in places {
                assert!(
                    fields.iter().any(|field| covers(place, field)),
                    "{}{place} is not a field any more",
                    schema.id
                );
            }
        }
        let listed = WAITING.iter().map(|id| (*id).to_owned()).collect();
        assert_eq!(waiting, listed, "kinds without an editor");
    }

    /// What the New dialog makes is complete, and so is what a picker makes.
    #[test]
    fn a_start_from_a_name_fits_the_type() {
        for schema in BindingCatalog::default().schemas() {
            for name in [
                "Shop",
                "A <long> name \\ that is much wider than any title in the game can ever be",
            ] {
                let Some(mut payload) = start(&schema.id, name) else {
                    continue;
                };
                // The save fills in what is still to be made.
                let item = atoll_types::ContentId::generate();
                super::super::settle::Made::Entry {
                    wish: settle::new_entry("atoll.item", name),
                    id: item.to_string(),
                }
                .fill(&mut payload);
                match schema.id.as_str() {
                    "atoll.item" => {
                        let item: atoll_content::Item = serde_json::from_value(payload).unwrap();
                        assert!(item.analyze().1.is_empty());
                    }
                    "atoll.hud" => {
                        let hud: atoll_content::Hud = serde_json::from_value(payload).unwrap();
                        assert!(hud.analyze().1.is_empty());
                    }
                    "atoll.scene" => {
                        let scene: atoll_content::Scene = serde_json::from_value(payload).unwrap();
                        assert!(scene.analyze().1.is_empty());
                    }
                    "atoll.message" | "atoll.sidebar" | "atoll.tab_list" => {
                        BindingCatalog::default()
                            .compile(&schema.id, &payload)
                            .unwrap();
                    }
                    _ => {
                        let target = validation::Target {
                            schema: "atoll.item".into(),
                            schema_version: 1,
                            revision: 1,
                            payload: start("atoll.item", name).unwrap(),
                        };
                        validation::check(&schema, &payload, &[(item, target)].into(), &|_| true)
                            .unwrap_or_else(|problem| panic!("{}: {problem:?}", schema.id));
                    }
                }
            }
        }
    }

    #[test]
    fn an_id_for_the_program_looks_like_the_real_one() {
        let id = fresh_id("kitentry");
        assert!(id.parse::<atoll_kraken::builtin::KitEntryId>().is_ok());
        assert_ne!(id, fresh_id("kitentry"));
    }
}
