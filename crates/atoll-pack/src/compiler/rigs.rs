//! Lower only visible geometry. Editor file paths never become pack paths.
//! The item selector identifies a logical part across releases, while the
//! model and sprite resources identify immutable content shared across rigs.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{AssetHash, AssetRef, ContentId, Severity};
use atoll_model::{
    BakeError, BakedDisplay, ImportError, Model, RigNode, RuntimeDisplay, RuntimeRig, Texture,
    TextureSource, bake, import_bbmodel,
};
use atoll_store::BlobId;
use serde_json::json;

use super::{
    Diagnostic, DiagnosticCode,
    archive::packaging,
    escape,
    render::{Renderer, file},
};
use crate::assets::TexturePurpose;

enum Sprite {
    Embedded(Vec<u8>),
    External {
        asset: AssetRef,
        meta: Option<AssetRef>,
    },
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

    fn import_rig(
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
            sprites.insert(hash, Sprite::External { asset, meta });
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
                    Sprite::External { asset, meta } => (
                        self.read(&asset, pointer, DiagnosticCode::MissingTexture)?,
                        meta,
                    ),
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

    pub(super) fn rig(
        &mut self,
        owner: ContentId,
        source: &AssetRef,
        bindings: &BTreeMap<String, AssetRef>,
        bytes: &[u8],
        path: &str,
    ) -> Result<(), Diagnostic> {
        let pointer = format!("{path}/model");
        let (model, mut sprites) = self.import_rig(source, bindings, bytes, path)?;
        let baked = bake(&model, self.profile.bake).map_err(|e| bake_error(&pointer, e))?;
        self.warnings
            .extend(baked.diagnostics.into_iter().map(|d| Diagnostic {
                severity: Severity::Warning,
                code: DiagnosticCode::Bake(d.code),
                path: format!("{pointer}{}", d.path),
                message: d.code.to_string(),
            }));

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
        self.rigs.insert(owner, RuntimeRig { nodes });
        Ok(())
    }
}
