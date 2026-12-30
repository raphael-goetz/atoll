//! Resolve names from the finished files, independently of the compiler's
//! bookkeeping. A digest alone cannot detect a typo in a generated reference.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use atoll_content::Kind;
use serde_json::Value;

use super::{BedrockIndex, Diagnostic, DiagnosticCode, Files};
use crate::{assets, compiler::escape};

const LANGUAGES: &str = "texts/languages.json";
const SOUNDS: &str = "sounds/sound_definitions.json";

fn invalid(path: &str) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::Integrity,
        format!("/bedrock/{}", escape(path)),
        format!("The Bedrock pack has a missing or invalid reference in {path}."),
    )
}

// Generated per-face UVs can be larger than the source model. Apply the
// reader's limits while writing too, so capacity is reported at pack.check.
fn limits() -> assets::Limits {
    assets::Limits {
        max_json_nodes: 1_000_000,
        max_json_bytes: 32 * 1024 * 1024,
        ..Default::default()
    }
}

fn fits(value: &Value, nodes: &mut usize, depth: usize) -> bool {
    if *nodes == 0 {
        return false;
    }
    *nodes -= 1;
    match value {
        Value::Array(values) => depth > 0 && values.iter().all(|v| fits(v, nodes, depth - 1)),
        Value::Object(values) => depth > 0 && values.values().all(|v| fits(v, nodes, depth - 1)),
        _ => true,
    }
}

pub(super) fn check_size(value: &Value, bytes: usize) -> Result<(), Diagnostic> {
    let mut limits = limits();
    if bytes > limits.max_json_bytes
        || !fits(value, &mut limits.max_json_nodes, limits.max_json_depth)
    {
        return Err(Diagnostic::error(
            DiagnosticCode::LimitExceeded,
            "/bedrock/files",
            "A generated Bedrock file exceeds 32 MiB or the JSON complexity limit.",
        ));
    }
    Ok(())
}

fn document(path: &str, bytes: &[u8]) -> Result<Value, Diagnostic> {
    let limits = limits();
    assets::json::parse(bytes, &limits, limits.max_json_nodes).map_err(|_| invalid(path))
}

type Names = BTreeSet<String>;

#[derive(Default)]
struct Catalog {
    // Geometry declares bones. An animation consumes a subset of those bones.
    models: BTreeMap<String, Names>,
    clips: BTreeMap<String, Names>,
    controllers: BTreeMap<String, Value>,
    icons: Names,
    terrain: Names,
    sounds: Names,
}

// This visitor accepts only the resource forms the compiler writes. In
// particular, no other pack can satisfy an unresolved Atoll name.
impl Catalog {
    fn add(&mut self, files: &Files, path: &str, doc: &Value) -> Option<()> {
        match path {
            "textures/item_texture.json" | "textures/terrain_texture.json" => {
                let atlas = if path == "textures/item_texture.json" {
                    &mut self.icons
                } else {
                    &mut self.terrain
                };
                for (key, entry) in doc["texture_data"].as_object()? {
                    let texture = entry["textures"].as_str()?;
                    files.get(&format!("{texture}.png"))?;
                    atlas.insert(key.clone());
                }
            }
            SOUNDS => {
                for (name, event) in doc["sound_definitions"].as_object()? {
                    let variants = event["sounds"].as_array()?;
                    if variants.is_empty() {
                        return None;
                    }
                    for variant in variants {
                        let recording = variant["name"].as_str()?;
                        files.get(&format!("{recording}.ogg"))?;
                    }
                    self.sounds.insert(name.clone());
                }
            }
            _ if path.starts_with("models/") => {
                for model in doc["minecraft:geometry"].as_array()? {
                    let name = model["description"]["identifier"].as_str()?;
                    let mut bones = Names::new();
                    for bone in model["bones"].as_array()? {
                        // The exporter emits parents first. Self-links,
                        // cycles and references across models all fail here.
                        if let Some(parent) = bone.get("parent") {
                            bones.get(parent.as_str()?)?;
                        }
                        if !bones.insert(bone["name"].as_str()?.to_owned()) {
                            return None;
                        }
                    }
                    if self.models.insert(name.to_owned(), bones).is_some() {
                        return None;
                    }
                }
            }
            _ if path.starts_with("animations/") => {
                for (name, clip) in doc["animations"].as_object()? {
                    let bones = clip["bones"].as_object()?.keys().cloned().collect();
                    if self.clips.insert(name.clone(), bones).is_some() {
                        return None;
                    }
                }
            }
            _ if path.starts_with("render_controllers/") => {
                for (name, controller) in doc["render_controllers"].as_object()? {
                    if self
                        .controllers
                        .insert(name.clone(), controller.clone())
                        .is_some()
                    {
                        return None;
                    }
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn client(&self, files: &Files, desc: &Value) -> Option<Names> {
        let geometry = desc["geometry"].as_object()?;
        let textures = desc["textures"].as_object()?;
        let materials = desc["materials"].as_object()?;
        for model in geometry.values() {
            self.models.get(model.as_str()?)?;
        }
        for texture in textures.values() {
            files.get(&format!("{}.png", texture.as_str()?))?;
        }
        let controllers = desc["render_controllers"].as_array()?;
        if controllers.is_empty()
            || materials.values().any(|material| {
                !matches!(
                    material.as_str(),
                    Some("entity_alphatest" | "entity_emissive_alpha")
                )
            })
        {
            return None;
        }
        for controller in controllers {
            let name = if let Some(name) = controller.as_str() {
                name
            } else {
                let conditions = controller.as_object()?;
                let (name, condition) = conditions.iter().next()?;
                if conditions.len() != 1 || condition.as_str()?.is_empty() {
                    return None;
                }
                name.as_str()
            };
            let rule = self.controllers.get(name)?;
            geometry.get(&alias(&rule["geometry"], "geometry.")?)?;
            for texture in rule["textures"].as_array()? {
                textures.get(&alias(texture, "texture.")?)?;
            }
            for mapping in rule["materials"].as_array()? {
                for material in mapping.as_object()?.values() {
                    materials.get(&alias(material, "material.")?)?;
                }
            }
        }
        let bones = self.models.get(desc["geometry"]["default"].as_str()?)?;
        let mut clips = Names::new();
        if let Some(animations) = desc.get("animations") {
            for animation in animations.as_object()?.values() {
                let name = animation.as_str()?;
                if !self.clips.get(name)?.is_subset(bones) {
                    return None;
                }
                clips.insert(name.to_owned());
            }
        }
        if let Some(actions) = desc["scripts"].get("animate") {
            for action in actions.as_array()? {
                if let Some(name) = action.as_str() {
                    desc["animations"].get(name)?;
                } else {
                    for name in action.as_object()?.keys() {
                        desc["animations"].get(name)?;
                    }
                }
            }
        }
        Some(clips)
    }

    fn block(&self, components: &Value) -> Option<()> {
        let name = components["minecraft:geometry"]["identifier"].as_str()?;
        if name != "minecraft:geometry.full_block" {
            self.models.get(name)?;
        }
        let materials = components["minecraft:material_instances"].as_object()?;
        materials.get("*")?;
        for material in materials.values() {
            let name = material["texture"].as_str()?;
            if name != "stone" {
                self.terrain.get(name)?;
            }
        }
        Some(())
    }
}

fn alias(value: &Value, prefix: &str) -> Option<String> {
    Some(
        value
            .as_str()?
            .to_ascii_lowercase()
            .strip_prefix(prefix)?
            .to_owned(),
    )
}

// Conditions are generated conjunctions of comparisons, never authored Molang.
fn condition(expression: &str, properties: &BTreeMap<String, Vec<String>>) -> Option<()> {
    let mut seen = BTreeSet::new();
    for term in expression.split(" && ") {
        let (key, value) = term
            .strip_prefix("q.block_state('")?
            .strip_suffix('\'')?
            .split_once("') == '")?;
        if !seen.insert(key) || !properties.get(key)?.iter().any(|v| v == value) {
            return None;
        }
    }
    (seen.len() == properties.len()).then_some(())
}

fn languages(files: &Files, required: &Names) -> Result<(), Diagnostic> {
    let bad = || invalid(LANGUAGES);
    let list = document(LANGUAGES, files.get(LANGUAGES).ok_or_else(bad)?)?;
    let mut available = Names::new();
    for code in list.as_array().ok_or_else(bad)? {
        let locale = code.as_str().ok_or_else(bad)?.to_ascii_lowercase();
        let path = format!("texts/{locale}.lang");
        let text = files.get(&path).ok_or_else(bad)?;
        let text = std::str::from_utf8(text).map_err(|_| invalid(&path))?;
        // Bound memory by the number of indexed names, even when there are
        // many additional tooltip lines and HUD messages.
        let mut missing: BTreeSet<_> = required.iter().map(String::as_str).collect();
        for line in text.lines() {
            let (key, _) = line.split_once('=').ok_or_else(|| invalid(&path))?;
            missing.remove(key);
        }
        if !available.insert(locale) || !missing.is_empty() {
            return Err(invalid(&path));
        }
    }
    available.contains("en_us").then_some(()).ok_or_else(bad)
}

fn pictures(files: &Files, index: &BedrockIndex) -> Result<(), Diagnostic> {
    let mut cells = BTreeSet::new();
    let mut pages = BTreeSet::new();
    for (font, pictures) in &index.pictures {
        if index.entries.get(font).map(|e| e.kind) != Some(Kind::Font) {
            return Err(invalid("pictures"));
        }
        for picture in pictures.values() {
            if !matches!(picture.character, '\u{e200}'..='\u{f8ff}')
                || !cells.insert(picture.character)
            {
                return Err(invalid("pictures"));
            }
            pages.insert(u32::from(picture.character) >> 8);
        }
    }
    for page in pages {
        let path = format!("font/glyph_{page:02x}.png");
        let bad = || invalid(&path);
        let mut decoder = png::Decoder::new(Cursor::new(files.get(&path).ok_or_else(bad)?));
        let header = decoder.read_header_info().map_err(|_| bad())?;
        if (header.width, header.height) != (256, 256) {
            return Err(bad());
        }
    }
    Ok(())
}

#[derive(Default)]
struct Clients {
    entities: BTreeMap<String, Names>,
    attachables: BTreeMap<String, Names>,
}

fn clients(files: &Files, catalog: &Catalog) -> Result<Clients, Diagnostic> {
    let mut clients = Clients::default();
    for (path, bytes) in files {
        let (kind, table) = if path.starts_with("entity/") {
            ("minecraft:client_entity", &mut clients.entities)
        } else if path.starts_with("attachables/") {
            ("minecraft:attachable", &mut clients.attachables)
        } else {
            continue;
        };
        let bad = || invalid(path);
        let doc = document(path, bytes)?;
        let desc = &doc[kind]["description"];
        let name = desc["identifier"].as_str().ok_or_else(bad)?;
        let clips = catalog.client(files, desc).ok_or_else(bad)?;
        if table.insert(name.to_owned(), clips).is_some() {
            return Err(bad());
        }
    }
    Ok(clients)
}

pub(super) fn references(files: &Files, index: &BedrockIndex) -> Result<(), Diagnostic> {
    let mut catalog = Catalog::default();
    for (path, bytes) in files {
        if !path.ends_with(".json")
            || path == "manifest.json"
            || path == LANGUAGES
            || path.starts_with("entity/")
            || path.starts_with("attachables/")
        {
            continue;
        }
        let doc = document(path, bytes)?;
        catalog
            .add(files, path, &doc)
            .ok_or_else(|| invalid(path))?;
    }
    // Link after collecting declarations: ZIP order need not match dependency order.
    let mut clients = clients(files, &catalog)?;
    let mut labels = Names::new();
    let blocks: BTreeSet<_> = index
        .entries
        .values()
        .filter(|entry| entry.kind == Kind::Block)
        .map(|entry| entry.name.as_str())
        .collect();
    for (id, entry) in &index.entries {
        let name = &entry.name;
        match entry.kind {
            Kind::Item => {
                let bad = || invalid("items");
                let components = index.items.get(id).ok_or_else(bad)?;
                let icon = components["minecraft:icon"]["textures"]["default"]
                    .as_str()
                    .ok_or_else(bad)?;
                if icon.starts_with("atoll_") {
                    catalog.icons.get(icon).ok_or_else(bad)?;
                    clients.attachables.remove(name).ok_or_else(bad)?;
                }
                if let Some(placer) = components.get("minecraft:block_placer") {
                    let block = placer["block"].as_str().ok_or_else(bad)?;
                    blocks.get(block).ok_or_else(bad)?;
                }
                let key = format!("item.{name}.name");
                if components["minecraft:display_name"]["value"] != key {
                    return Err(bad());
                }
                labels.insert(key);
            }
            Kind::Block => {
                let bad = || invalid("blocks");
                let block = index.blocks.get(id).ok_or_else(bad)?;
                let key = format!("tile.{name}.name");
                if block.components["minecraft:display_name"] != key {
                    return Err(bad());
                }
                labels.insert(key);
                catalog.block(&block.components).ok_or_else(bad)?;
                let expected = block
                    .properties
                    .values()
                    .try_fold(usize::from(!block.properties.is_empty()), |n, domain| {
                        n.checked_mul(domain.len())
                    });
                if expected != Some(block.permutations.len()) {
                    return Err(bad());
                }
                let mut seen = BTreeSet::new();
                for permutation in &block.permutations {
                    let expression = permutation["condition"].as_str().ok_or_else(bad)?;
                    if !seen.insert(expression) {
                        return Err(bad());
                    }
                    condition(expression, &block.properties).ok_or_else(bad)?;
                    catalog.block(&permutation["components"]).ok_or_else(bad)?;
                }
            }
            Kind::Sound => {
                if !catalog.sounds.remove(name) {
                    return Err(invalid(SOUNDS));
                }
                if let Some(channels) = index.sound_channels.get(name) {
                    for event in channels.values().filter(|e| *e != name) {
                        if !catalog.sounds.remove(event) {
                            return Err(invalid(SOUNDS));
                        }
                    }
                }
            }
            Kind::Mob | Kind::Furniture | Kind::Rig => {
                labels.insert(format!("entity.{name}.name"));
            }
            _ => {}
        }
    }
    for (id, entity) in &index.entities {
        let bad = || invalid("entities");
        let entry = index.entries.get(id).ok_or_else(bad)?;
        let clips = clients
            .entities
            .remove(&entity.identifier)
            .ok_or_else(bad)?;
        if !matches!(entry.kind, Kind::Mob | Kind::Rig | Kind::Furniture)
            || entry.name != entity.identifier
            || entry.number != entity.runtime_id
            || entity.animations.values().any(|clip| !clips.contains(clip))
        {
            return Err(bad());
        }
    }
    if !clients.entities.is_empty()
        || !clients.attachables.is_empty()
        || !catalog.sounds.is_empty()
        || index
            .items
            .keys()
            .any(|id| index.entries.get(id).map(|e| e.kind) != Some(Kind::Item))
        || index
            .blocks
            .keys()
            .any(|id| index.entries.get(id).map(|e| e.kind) != Some(Kind::Block))
    {
        return Err(invalid("index"));
    }
    pictures(files, index)?;
    languages(files, &labels)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::compiler::bedrock::{BedrockEntry, EntityDefinition};
    use serde_json::json;

    #[test]
    fn generated_documents_must_fit_the_readers_budget() {
        let value = json!({"a":[1,2]});
        assert!(fits(&value, &mut 4, 2));
        assert!(!fits(&value, &mut 3, 2));
        assert!(!fits(&value, &mut 4, 1));
        assert!(check_size(&value, limits().max_json_bytes + 1).is_err());
    }

    fn localized() -> Files {
        Files::from([
            (LANGUAGES.into(), br#"["en_US","de_DE"]"#.to_vec()),
            (
                "texts/en_us.lang".into(),
                b"entity.atoll:bird.name=Bird\n".to_vec(),
            ),
            (
                "texts/de_de.lang".into(),
                b"entity.atoll:bird.name=Vogel\n".to_vec(),
            ),
        ])
    }

    fn actor() -> (Files, BedrockIndex) {
        let mut files = localized();
        for (path, value) in [
            (
                "models/entity/bird.geo.json",
                json!({"minecraft:geometry":[{
                    "description":{"identifier":"geometry.atoll.bird"},
                    "bones":[{"name":"root"},{"name":"wing","parent":"root"}]
                }]}),
            ),
            (
                "animations/flight.json",
                json!({"animations":{
                    "animation.atoll.flight":{"bones":{"wing":{"rotation":[0,0,20]}}}
                }}),
            ),
            (
                "render_controllers/actor.json",
                json!({"render_controllers":{
                    "controller.render.atoll.entity":{"geometry":"Geometry.default",
                        "materials":[{"*":"Material.default"}],"textures":["Texture.default"]}
                }}),
            ),
            (
                "entity/bird.json",
                json!({"minecraft:client_entity":{"description":{
                    "identifier":"atoll:bird","geometry":{"default":"geometry.atoll.bird"},
                    "textures":{"default":"textures/bird"},"materials":{"default":"entity_alphatest"},
                    "animations":{"a0":"animation.atoll.flight"},"scripts":{"animate":["a0"]},
                    "render_controllers":["controller.render.atoll.entity"]
                }}}),
            ),
        ] {
            files.insert(path.into(), value.to_string().into_bytes());
        }
        files.insert("textures/bird.png".into(), Vec::new());
        let id = "cnt_00000000000000000000000001".parse().unwrap();
        let mut index = BedrockIndex::default();
        index.entries.insert(
            id,
            BedrockEntry {
                key: "demo:bird".parse().unwrap(),
                kind: Kind::Mob,
                name: "atoll:bird".into(),
                number: 123,
            },
        );
        index.entities.insert(
            id,
            EntityDefinition {
                identifier: "atoll:bird".into(),
                runtime_id: 123,
                animations: BTreeMap::from([("fly".into(), "animation.atoll.flight".into())]),
            },
        );
        (files, index)
    }

    #[test]
    fn every_resource_link_reaches_a_file() {
        let (files, index) = actor();
        references(&files, &index).unwrap();
        for path in files.keys() {
            let mut missing = files.clone();
            missing.remove(path);
            assert!(
                references(&missing, &index).is_err(),
                "accepted missing {path}"
            );
        }
    }

    #[test]
    fn a_matching_file_name_does_not_prove_a_matching_symbol() {
        let (files, index) = actor();
        for (path, symbol) in [
            ("animations/flight.json", "wing"),
            ("models/entity/bird.geo.json", "geometry.atoll.bird"),
            ("render_controllers/actor.json", "Texture.default"),
            ("entity/bird.json", "animation.atoll.flight"),
            ("texts/de_de.lang", "entity.atoll:bird.name"),
        ] {
            let mut wrong = files.clone();
            let text = std::str::from_utf8(&files[path]).unwrap();
            wrong.insert(path.into(), text.replace(symbol, "unknown").into_bytes());
            assert!(
                references(&wrong, &index).is_err(),
                "accepted wrong {symbol}"
            );
        }
    }

    #[test]
    fn state_conditions_must_refer_to_declared_values() {
        let properties = BTreeMap::from([
            ("atoll:facing".into(), vec!["west".into(), "east".into()]),
            ("atoll:lit".into(), vec!["off".into(), "on".into()]),
        ]);
        let rule = "q.block_state('atoll:facing') == 'west' && q.block_state('atoll:lit') == 'on'";
        assert!(condition(rule, &properties).is_some());
        assert!(condition(&rule.replace("west", "up"), &properties).is_none());
        assert!(condition(&rule.replace("lit", "bright"), &properties).is_none());
    }

    #[test]
    fn catalogs_cannot_refer_to_an_absent_texture_or_recording() {
        let atlas = json!({"texture_data":{"atoll_tile":{"textures":"textures/blocks/tile"}}});
        let event = json!({"sound_definitions":{"atoll:bell":{"sounds":[{"name":"sounds/bell"}]}}});
        for (path, document, file) in [
            (
                "textures/terrain_texture.json",
                atlas,
                "textures/blocks/tile.png",
            ),
            (SOUNDS, event, "sounds/bell.ogg"),
        ] {
            let mut catalog = Catalog::default();
            let mut files = Files::new();
            assert!(catalog.add(&files, path, &document).is_none());
            files.insert(file.into(), Vec::new());
            assert!(catalog.add(&files, path, &document).is_some());
        }
    }

    #[test]
    fn a_placer_must_name_a_released_block() {
        use crate::compiler::bedrock::BlockDefinition;

        let mut files = localized();
        for path in ["texts/en_us.lang", "texts/de_de.lang"] {
            files.insert(
                path.into(),
                b"item.atoll:kit.name=Kit\ntile.atoll:tile.name=Tile\n".to_vec(),
            );
        }
        let mut index = BedrockIndex::default();
        let item = "cnt_00000000000000000000000001".parse().unwrap();
        let tile = "cnt_00000000000000000000000002".parse().unwrap();
        index.entries.insert(
            item,
            BedrockEntry {
                key: "atoll:kit".parse().unwrap(),
                kind: Kind::Item,
                name: "atoll:kit".into(),
                number: 10000,
            },
        );
        index.entries.insert(
            tile,
            BedrockEntry {
                key: "atoll:tile".parse().unwrap(),
                kind: Kind::Block,
                name: "atoll:tile".into(),
                number: 10001,
            },
        );
        index.items.insert(
            item,
            json!({
                "minecraft:icon":{"textures":{"default":"paper"}},
                "minecraft:display_name":{"value":"item.atoll:kit.name"},
                "minecraft:block_placer":{"block":"atoll:tile"}
            }),
        );
        index.blocks.insert(
            tile,
            BlockDefinition {
                properties: BTreeMap::new(),
                permutations: Vec::new(),
                components: json!({
                    "minecraft:display_name":"tile.atoll:tile.name",
                    "minecraft:geometry":{"identifier":"minecraft:geometry.full_block"},
                    "minecraft:material_instances":{"*":{"texture":"stone"}}
                }),
            },
        );
        references(&files, &index).unwrap();
        index.items.get_mut(&item).unwrap()["minecraft:block_placer"]["block"] = json!("atoll:kit");
        assert!(references(&files, &index).is_err());
    }

    #[test]
    fn a_picture_needs_its_own_page_and_unique_cell() {
        use crate::compiler::bedrock::Picture;

        let mut files = localized();
        let mut index = BedrockIndex::default();
        let id = "cnt_00000000000000000000000002".parse().unwrap();
        index.entries.insert(
            id,
            BedrockEntry {
                key: "demo:icons".parse().unwrap(),
                kind: Kind::Font,
                name: "atoll:icons".into(),
                number: 124,
            },
        );
        let picture = Picture {
            name: "atoll:icons_bird".into(),
            character: '\u{e200}',
        };
        index
            .pictures
            .entry(id)
            .or_default()
            .insert("bird".into(), picture.clone());
        assert!(references(&files, &index).is_err());
        let mut bytes = Vec::new();
        let encoder = png::Encoder::new(&mut bytes, 256, 256);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![0; 256 * 256]).unwrap();
        writer.finish().unwrap();
        files.insert("font/glyph_e2.png".into(), bytes);
        references(&files, &index).unwrap();
        index
            .pictures
            .entry(id)
            .or_default()
            .insert("other".into(), picture);
        assert!(references(&files, &index).is_err());
    }
}
