//! Lower only visible geometry. Editor file paths never become pack paths.
//! The item selector identifies a logical part across releases, while the
//! model and sprite resources identify immutable content shared across rigs.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{AssetHash, AssetRef, ContentId, Definition, Key, Severity};
use atoll_model::{
    BakeError, BakedDisplay, Bone, ImportError, Model, RigNode, RuntimeDisplay, RuntimeRig,
    Texture, TextureSource, animation::check_clip, bake, import_bbmodel, rig::Rig,
};
use atoll_store::BlobId;
use serde_json::json;

use super::{
    Diagnostic, DiagnosticCode,
    archive::{RigMotion, packaging},
    escape,
    render::{Renderer, file},
};
use crate::assets::TexturePurpose;

pub(super) enum Sprite {
    Embedded(Vec<u8>),
    /// Equal files, each with its animation sidecar.
    External(Vec<(AssetRef, Option<AssetRef>)>),
}

fn import_error(pointer: &str, error: ImportError) -> Diagnostic {
    let (path, reason) = match error {
        ImportError::Invalid { path, reason } => (path, reason),
        ImportError::Json { reason, .. } => (String::new(), reason),
        ImportError::Unsupported(report) => (
            report
                .diagnostics
                .into_iter()
                .next()
                .map_or_else(String::new, |d| d.path),
            "Unsupported Blockbench geometry",
        ),
    };
    Diagnostic::error(
        DiagnosticCode::InvalidAsset,
        format!("{pointer}{path}"),
        reason,
    )
}

fn bake_error(pointer: &str, error: BakeError) -> Diagnostic {
    let (code, path, reason) = match error {
        BakeError::Invalid { path, reason } => (DiagnosticCode::InvalidAsset, path, reason),
        BakeError::MissingTexture { path } => (
            DiagnosticCode::MissingTexture,
            path,
            "Missing model texture",
        ),
    };
    Diagnostic::error(code, format!("{pointer}{path}"), reason)
}

// A stack has no display entities to carry per-bone transforms. Flatten
// translations before baking so every cube uses the same item origin.
fn flatten_item(model: &mut Model, pointer: &str) -> Result<(), Diagnostic> {
    let origin = if model.meta.model_format.as_deref() == Some("java_block") {
        [-8.; 3] // The baker centers geometry at [8, 8, 8].
    } else {
        [0.; 3]
    };
    let mut frames = Vec::with_capacity(model.bones.len());
    let mut cubes = Vec::new();
    for (index, bone) in model.bones.drain(..).enumerate() {
        // The importer guarantees parent-first order.
        let (parent, visible) = bone.parent.map_or((origin, true), |i| frames[i]);
        let pivot: [f64; 3] = std::array::from_fn(|i| parent[i] + bone.pivot[i]);
        let visible = visible && bone.visibility && bone.export;
        frames.push((pivot, visible));
        if !visible {
            continue;
        }
        if bone.rotation != [0.; 3] {
            return Err(Diagnostic::error(
                DiagnosticCode::UnsupportedFeature,
                format!("{pointer}/bones/{index}/rotation"),
                "Bake group rotations into individual cubes before exporting a static item",
            ));
        }
        for mut cube in bone.cubes {
            for point in [&mut cube.from, &mut cube.to, &mut cube.origin] {
                for (value, offset) in point.iter_mut().zip(pivot) {
                    *value += offset;
                }
            }
            cubes.push(cube);
        }
    }
    model.bones.push(Bone {
        uuid: None,
        name: String::new(),
        parent: None,
        pivot: [0.; 3],
        rotation: [0.; 3],
        visibility: true,
        export: true,
        cubes,
        locators: Vec::new(),
    });
    Ok(())
}

impl Renderer<'_> {
    fn external_sprite(&self, source: &AssetRef, texture: &Texture) -> Option<AssetRef> {
        let namespace = if texture.namespace.is_empty() {
            source.path.namespace()
        } else {
            &texture.namespace
        };
        let name = if texture.folder.is_empty() {
            texture.path.as_deref().unwrap_or(&texture.name).to_owned()
        } else {
            format!("{}/{}", texture.folder, texture.name)
        };
        // A qualified resource never falls back to a different namespace or
        // basename. Only plain relative links may refer to a model sibling.
        if texture.namespace.is_empty() && texture.folder.is_empty() {
            if let Some((ns, path)) = name.split_once(':') {
                return self
                    .binding(&name)
                    .or_else(|| self.binding(&format!("{ns}:textures/{path}")));
            }
            if let Some((dir, _)) = source.path.path().rsplit_once('/')
                && let Some(asset) = self.binding(&format!("{namespace}:{dir}/{name}"))
            {
                return Some(asset);
            }
        }
        self.binding(&format!("{namespace}:{name}"))
            .or_else(|| self.binding(&format!("{namespace}:textures/{name}")))
    }

    pub(super) fn import_rig(
        &self,
        source: &AssetRef,
        bindings: &BTreeMap<String, AssetRef>,
        bytes: &[u8],
        path: &str,
    ) -> Result<(Model, BTreeMap<AssetHash, Sprite>), Diagnostic> {
        let pointer = format!("{path}/model");
        let mut sprites = BTreeMap::new();
        let mut model = import_bbmodel(bytes, |source| {
            let TextureSource::Embedded(png) = source else {
                return None;
            };
            let hash: AssetHash = BlobId::digest(png).to_string().parse().ok()?;
            sprites
                .entry(hash.clone())
                .or_insert_with(|| Sprite::Embedded(png.to_vec()));
            Some(hash)
        })
        .map_err(|e| import_error(&pointer, e))?
        .model;

        // Explicit rig variables override embedded pixels. External references
        // are resolved exclusively against the frozen, namespaced asset map.
        let mut bound = BTreeSet::new();
        for texture in &mut model.textures {
            let asset = if let Some(asset) = bindings.get(&texture.id) {
                if !bound.insert(&texture.id) {
                    return Err(Diagnostic::error(
                        DiagnosticCode::InvalidAsset,
                        format!("{path}/textures/{}", escape(&texture.id)),
                        "Ambiguous texture variable",
                    ));
                }
                asset.clone()
            } else if texture.hash.is_some() {
                continue;
            } else {
                let Some(asset) = self.external_sprite(source, texture) else {
                    continue;
                };
                asset
            };
            let meta = self.texture_meta(&asset);
            // Equal PNGs with different animation sidecars are different sprites.
            let hash = match &meta {
                Some(meta) => BlobId::digest(format!("{}:{}", asset.hash, meta.hash).as_bytes())
                    .to_string()
                    .parse()
                    .map_err(packaging)?,
                None => asset.hash.clone(),
            };
            texture.hash = Some(hash.clone());
            // Several paths can hold the same picture. A later build needs each
            // of them to resolve the same slots.
            match sprites.get_mut(&hash) {
                Some(Sprite::External(sources)) => sources.push((asset, meta)),
                _ => {
                    sprites.insert(hash, Sprite::External(vec![(asset, meta)]));
                }
            }
        }
        if let Some(name) = bindings.keys().find(|name| !bound.contains(name)) {
            return Err(Diagnostic::error(
                DiagnosticCode::MissingTexture,
                format!("{path}/textures/{}", escape(name)),
                "Unknown model texture variable",
            ));
        }

        Ok((model, sprites))
    }

    fn geometry(
        &mut self,
        part: BakedDisplay,
        sprites: &mut BTreeMap<AssetHash, Sprite>,
        pointer: &str,
    ) -> Result<String, Diagnostic> {
        let mut textures = BTreeMap::new();
        for (slot, hash) in part.textures {
            // A neutral path avoids automatic directory sources. The model
            // graph chooses items (104) or blocks (46) after overlay merging.
            let resource = format!("atoll:rig/{hash}");
            if let Some(sprite) = sprites.remove(&hash) {
                let (bytes, meta) = match sprite {
                    Sprite::Embedded(bytes) => (bytes, None),
                    Sprite::External(sources) => {
                        let mut first = None;
                        for (asset, meta) in sources {
                            let bytes =
                                self.read(&asset, pointer, DiagnosticCode::MissingTexture)?;
                            self.used
                                .borrow_mut()
                                .extend(meta.iter().map(|meta| meta.path.clone()));
                            first.get_or_insert((bytes, meta));
                        }
                        first.unwrap_or_default()
                    }
                };
                // Both clients' SpriteResourceLoader.create accepts rectangular PNGs.
                self.write_texture(
                    file(&resource, "textures", ".png"),
                    bytes,
                    meta.as_ref(),
                    pointer,
                    TexturePurpose::General,
                )?;
            }
            textures.insert(slot, resource);
        }
        // Cubes form an unordered set within a rigid part. Deduplicate copies
        // even if Blockbench assigned their elements different UUIDs.
        let mut model = json!({"textures": textures, "elements": part.elements});
        model.sort_all_objects();
        if let Some(elements) = model["elements"].as_array_mut() {
            elements.sort_by_cached_key(|e| e.to_string());
        }
        let geometry = serde_json::to_vec(&model).map_err(packaging)?;
        let resource = format!("atoll:rig/{}", BlobId::digest(&geometry));
        let name = file(&resource, "models", ".json");
        self.put(name.clone(), geometry, pointer)?;
        self.roots.insert(name, (pointer.to_owned(), true));
        Ok(resource)
    }

    pub(super) fn blockbench(
        &mut self,
        owner: ContentId,
        item_selector: Option<&Key>,
        source: &AssetRef,
        bindings: &BTreeMap<String, AssetRef>,
        bytes: &[u8],
        path: &str,
    ) -> Result<(), Diagnostic> {
        let pointer = format!("{path}/model");
        let (mut model, mut sprites) = self.import_rig(source, bindings, bytes, path)?;
        if item_selector.is_some() {
            flatten_item(&mut model, &pointer)?;
        }
        let baked = bake(&model, self.profile.bake).map_err(|e| bake_error(&pointer, e))?;
        self.warnings
            .extend(baked.diagnostics.into_iter().map(|d| Diagnostic {
                severity: Severity::Warning,
                code: DiagnosticCode::Bake(d.code),
                path: format!("{pointer}{}", d.path),
                message: d.code.to_string(),
            }));

        if let Some(selector) = item_selector {
            let mut nodes = baked.nodes.into_iter();
            let Some(part) = nodes
                .next()
                .and_then(|node| node.display)
                .filter(|part| nodes.as_slice().is_empty() && part.compensation == 1.)
            else {
                return Err(Diagnostic::error(
                    DiagnosticCode::UnsupportedFeature,
                    &pointer,
                    "A static item needs visible geometry that fits one model without display transforms",
                ));
            };
            let resource = self.geometry(part, &mut sprites, &pointer)?;
            return self.item(selector.as_str(), &resource, &pointer);
        }

        let mut nodes = Vec::with_capacity(baked.nodes.len());
        for RigNode {
            id,
            parent,
            pivot,
            rotation,
            display,
        } in baked.nodes
        {
            let display = if let Some(part) = display {
                let selector = self.plan.part(owner, &id, &pointer)?;
                let display = RuntimeDisplay {
                    item_model: selector,
                    scale: part.scale,
                    compensation: part.compensation,
                };
                let resource = self.geometry(part, &mut sprites, &pointer)?;
                self.item(display.item_model.as_str(), &resource, &pointer)?;
                Some(display)
            } else {
                None
            };
            nodes.push(RigNode {
                id,
                parent,
                pivot,
                rotation,
                display,
            });
        }
        let graph = RuntimeRig { nodes };
        let bones = model.bones.iter().filter(|bone| bone.uuid.is_some());
        self.bones
            .insert(owner, bones.map(|bone| bone.name.clone()).collect());
        if self
            .content
            .entry(owner)
            .is_some_and(|entry| matches!(entry.definition, Definition::Rig(_)))
        {
            // A server prepares every clip of a rig at once, so one it cannot
            // play would keep the whole actor away.
            let rig = Rig::new(graph.clone()).map_err(|e| {
                Diagnostic::error(
                    DiagnosticCode::UnsupportedFeature,
                    pointer.clone(),
                    e.to_string(),
                )
            })?;
            for (i, clip) in model.animations.iter().enumerate() {
                check_clip(&rig, clip).map_err(|e| {
                    Diagnostic::error(
                        DiagnosticCode::UnsupportedFeature,
                        format!("{pointer}/animations/{i}"),
                        format!("Clip {:?} cannot be played: {e}", clip.name),
                    )
                })?;
            }
            // A repeated name refers to no bone. The compiler refuses a mob
            // that uses one.
            let mut bones = BTreeMap::new();
            for bone in &model.bones {
                if let Some(uuid) = &bone.uuid {
                    bones
                        .entry(bone.name.clone())
                        .and_modify(|known| *known = None)
                        .or_insert_with(|| Some(uuid.clone()));
                }
            }
            let bones = bones
                .into_iter()
                .filter_map(|(name, uuid)| Some((name, uuid?)))
                .collect();
            let clips = model.animations;
            self.motions.insert(owner, RigMotion { bones, clips });
        }
        self.rigs.insert(owner, graph);
        Ok(())
    }
}
