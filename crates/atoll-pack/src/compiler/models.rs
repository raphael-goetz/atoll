//! Lower source models and walk the bounded parent/override graph. Root models
//! are named by their content entry, so two blocks can bind the same template
//! to different textures without overwriting each other.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::AssetRef;
use serde_json::{Value, json};

use super::{
    ConflictPolicy, Diagnostic, DiagnosticCode, Overlay, escape,
    render::{Renderer, file, invalid},
};
use crate::assets::{self, AssetKind, TexturePurpose};

fn vanilla(resource: &str) -> bool {
    !resource.contains(':') || resource.starts_with("minecraft:")
}

fn unresolved(path: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::UnresolvedModel, path, message)
}

impl Renderer<'_> {
    fn parse_model(&self, bytes: &[u8], path: &str) -> Result<(AssetKind, Value), Diagnostic> {
        let value = assets::json::parse(bytes, &self.limits, self.limits.max_json_nodes)
            .map_err(|e| invalid(path, e))?;
        let (kind, _) = assets::model::validate(&value).map_err(|e| invalid(path, e))?;
        Ok((kind, value))
    }

    pub(super) fn model(
        &mut self,
        source: &AssetRef,
        bindings: &BTreeMap<String, AssetRef>,
        resource: &str,
        path: &str,
        item: bool,
        allow_stub: bool,
    ) -> Result<(), Diagnostic> {
        let pointer = format!("{path}/model");
        let bytes = self.read(source, &pointer, DiagnosticCode::UnresolvedModel)?;
        let (kind, mut model) = self.parse_model(&bytes, &pointer)?;
        if kind == AssetKind::Blockbench {
            if !allow_stub {
                return Err(unresolved(
                    &pointer,
                    "This definition requires a baked Java model",
                ));
            }
            // Step 42 replaces the single neutral root with baked bone geometry.
            model = json!({"parent":"minecraft:block/stone"});
        }
        let purpose = if item {
            TexturePurpose::Item
        } else {
            TexturePurpose::Block
        };
        for (slot, asset) in bindings {
            let path = format!("{path}/textures/{}", escape(slot));
            let name = self.texture(asset, &path, purpose)?;
            model["textures"][slot] = json!(name);
        }
        let name = file(resource, "models", ".json");
        self.json(name.clone(), &model, &pointer)?;
        self.roots.insert(name, (pointer, item));
        Ok(())
    }

    fn lookup(&self, resource: &str, folder: &str, suffix: &str) -> Option<AssetRef> {
        let (namespace, name) = resource.split_once(':').unwrap_or(("minecraft", resource));
        for prefix in [folder, ""] {
            for extension in [suffix, ""] {
                if let Some(asset) = self.binding(&format!("{namespace}:{prefix}{name}{extension}"))
                {
                    return Some(asset);
                }
            }
        }
        None
    }

    fn dependency(
        &mut self,
        resource: &str,
        pointer: &str,
        overlays: &[Overlay],
    ) -> Result<Option<String>, Diagnostic> {
        let name = file(resource, "models", ".json");
        if !self.files.contains_key(&name) {
            if let Some(asset) = self.lookup(resource, "models/", ".json") {
                let bytes = self.read(&asset, pointer, DiagnosticCode::UnresolvedModel)?;
                let (_, value) = self.parse_model(&bytes, pointer)?;
                self.json(name.clone(), &value, pointer)?;
            } else if vanilla(resource) && !overlays.iter().any(|o| o.files.contains_key(&name)) {
                return Ok(None);
            }
        }
        Ok(Some(name))
    }

    pub(super) fn resolve_models(&mut self, overlays: &[Overlay]) -> Result<(), Diagnostic> {
        let mut roots = std::mem::take(&mut self.roots);
        let mut inspected = BTreeSet::new();
        for (index, layer) in overlays.iter().enumerate().rev() {
            for name in layer.files.keys() {
                let Some(bytes) = self.files.get(name) else {
                    continue;
                };
                let item = match name.split('/').nth(2) {
                    Some("items") => true,
                    Some("blockstates") => false,
                    _ => continue,
                };
                if !name.ends_with(".json") || !inspected.insert(name) {
                    continue;
                }
                let path = format!("/overlays/{index}/files/{}", escape(name));
                let value: Value = serde_json::from_slice(bytes)
                    .map_err(|_| unresolved(&path, "Invalid model definition"))?;
                let mut links = BTreeSet::new();
                collect_links(&value, &mut links);
                for link in links {
                    if let Some(file) = self.dependency(link, &path, overlays)? {
                        roots
                            .entry(file)
                            .and_modify(|(_, only_items)| *only_items &= item)
                            .or_insert_with(|| (path.clone(), item));
                    }
                }
            }
        }

        let mut models = BTreeMap::new();
        let mut stack = BTreeSet::new();
        for (name, (pointer, item)) in &roots {
            self.visit(name, pointer, *item, overlays, &mut models, &mut stack)?;
        }
        // A shared sprite must have one home. Settle block usage before items,
        // then reject mixed-atlas models on clients with a split item atlas.
        for item in [false, true] {
            for (name, (pointer, is_item)) in &roots {
                if item != *is_item {
                    continue;
                }
                let sprites = effective_sprites(name, &models, pointer)?;
                let mut blocks = !item || !self.profile.separate_item_atlas;
                let mut items = false;
                for sprite in &sprites {
                    let path = sprite.split_once(':').map_or(*sprite, |(_, path)| path);
                    blocks |= path.starts_with("block/")
                        || self
                            .atlases
                            .get("blocks")
                            .is_some_and(|s| s.contains(*sprite));
                    items |= path.starts_with("item/")
                        || self
                            .atlases
                            .get("items")
                            .is_some_and(|s| s.contains(*sprite));
                }
                if self.profile.separate_item_atlas && blocks && items {
                    return Err(Diagnostic::error(
                        DiagnosticCode::UnsupportedFeature,
                        pointer,
                        "One model cannot mix block and item atlas sprites on this target",
                    ));
                }
                let atlas = if blocks { "blocks" } else { "items" };
                for sprite in sprites {
                    if !vanilla(sprite)
                        || self.files.contains_key(&file(sprite, "textures", ".png"))
                    {
                        self.atlases
                            .entry(atlas)
                            .or_default()
                            .insert(sprite.to_owned());
                    }
                }
            }
        }
        Ok(())
    }

    fn visit(
        &mut self,
        name: &str,
        pointer: &str,
        item: bool,
        overlays: &[Overlay],
        models: &mut BTreeMap<String, Model>,
        stack: &mut BTreeSet<String>,
    ) -> Result<(), Diagnostic> {
        if models.contains_key(name) {
            return Ok(());
        }
        if stack.len() >= self.profile.max_model_depth || !stack.insert(name.to_owned()) {
            return Err(unresolved(
                pointer,
                "Model cycle or parent depth limit exceeded",
            ));
        }
        // Follow the winning model's dependencies, including a replacement
        // supplied by a later layer. The merge still checks every collision.
        let mut selected = self.files.get(name);
        let mut origin = None;
        for (index, overlay) in overlays.iter().enumerate() {
            if let Some(bytes) = overlay.files.get(name)
                && (selected.is_none() || overlay.conflict == ConflictPolicy::PreferOverlay)
            {
                selected = Some(bytes);
                origin = Some(format!("/overlays/{index}/files/{}", escape(name)));
            }
        }
        let pointer = origin.as_deref().unwrap_or(pointer);
        let bytes = selected.ok_or_else(|| unresolved(pointer, format!("Missing model {name}")))?;
        let model = assets::json::parse(bytes, &self.limits, self.limits.max_json_nodes)
            .map_err(|e| invalid(pointer, e))?;
        let (kind, metadata) = assets::model::validate(&model).map_err(|e| invalid(pointer, e))?;
        if kind != AssetKind::Model {
            return Err(unresolved(pointer, "Expected a Java model dependency"));
        }
        let parent = model["parent"].as_str();
        let overrides = model["overrides"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["model"].as_str());
        for dependency in parent.into_iter().chain(overrides) {
            if let Some(next) = self.dependency(dependency, pointer, overlays)? {
                self.visit(&next, pointer, item, overlays, models, stack)?;
            }
        }
        for resource in &metadata.textures {
            let output = file(resource, "textures", ".png");
            if !self.files.contains_key(&output) {
                if let Some(asset) = self.lookup(resource, "textures/", ".png") {
                    let purpose = if item {
                        TexturePurpose::Item
                    } else {
                        TexturePurpose::Block
                    };
                    self.texture(&asset, pointer, purpose)?;
                } else if !vanilla(resource)
                    && !overlays.iter().any(|o| o.files.contains_key(&output))
                {
                    return Err(Diagnostic::error(
                        DiagnosticCode::MissingTexture,
                        pointer,
                        format!("Missing texture {resource}"),
                    ));
                }
            }
        }
        stack.remove(name);
        models.insert(
            name.to_owned(),
            Model {
                json: model,
                sprites: metadata.textures,
            },
        );
        Ok(())
    }
}

struct Model {
    json: Value,
    sprites: Vec<String>,
}

// Handles simple item models, nested selectors/conditionals and variant arrays.
fn collect_links<'a>(value: &'a Value, links: &mut BTreeSet<&'a str>) {
    match value {
        Value::Object(object) => {
            if let Some(model) = value["model"].as_str() {
                links.insert(model);
            }
            for child in object.values() {
                collect_links(child, links);
            }
        }
        Value::Array(children) => {
            for child in children {
                collect_links(child, links);
            }
        }
        _ => {}
    }
}

// Templates may leave slots open for children. Check aliases only after
// composing child-over-parent bindings and selecting inherited geometry.
fn effective_sprites<'a>(
    name: &str,
    models: &'a BTreeMap<String, Model>,
    pointer: &str,
) -> Result<BTreeSet<&'a str>, Diagnostic> {
    let mut sprites = BTreeSet::new();
    let mut slots = BTreeMap::new();
    let mut elements = None;
    let mut current = models.get(name);
    while let Some(model) = current {
        sprites.extend(model.sprites.iter().map(String::as_str));
        if let Some(textures) = model.json["textures"].as_object() {
            for (slot, value) in textures {
                slots.entry(slot.as_str()).or_insert(value);
            }
        }
        elements = elements.or_else(|| model.json["elements"].as_array());
        current = model.json["parent"]
            .as_str()
            .and_then(|p| models.get(&file(p, "models", ".json")));
    }
    let faces = elements
        .into_iter()
        .flatten()
        .flat_map(|element| element["faces"].as_object())
        .flat_map(|map| map.values())
        .map(|face| &face["texture"]);
    let mut resolved = BTreeSet::new();
    for value in slots.values().copied().chain(faces) {
        let mut reference = value.as_str();
        let mut visited = BTreeSet::new();
        while let Some(alias) = reference.and_then(|s| s.strip_prefix('#')) {
            if resolved.contains(alias) {
                break;
            }
            if !visited.insert(alias) {
                return Err(Diagnostic::error(
                    DiagnosticCode::MissingTexture,
                    pointer,
                    "Cyclic local texture reference",
                ));
            }
            reference = slots.get(alias).and_then(|v| v.as_str());
            if reference.is_none() {
                return Err(Diagnostic::error(
                    DiagnosticCode::MissingTexture,
                    pointer,
                    format!("Missing texture variable #{alias}"),
                ));
            }
        }
        resolved.extend(visited);
    }
    Ok(sprites)
}
