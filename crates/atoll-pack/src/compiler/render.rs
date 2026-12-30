use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AssetHash, AssetRef, CarrierFamily, ContentId, ContentSet, Definition, GlyphAdvances, Key, Npc,
    Recording, Sound, SoundSource,
};
use atoll_model::RuntimeRig;
use atoll_store::BlobId;
use serde_json::{Value, json};

use super::{
    AssetSource, Diagnostic, DiagnosticCode, Files, Overlay, Target, TargetProfile,
    allocation::Plan,
    archive::RigMotion,
    canonical_json, carriers,
    fonts::{Bitmap, vanilla_font},
    layers, overlay,
};
use crate::assets::{self, AssetMetadata, DeclaredKind, Limits, TexturePurpose};

pub(super) struct Renderer<'a> {
    pub(super) content: &'a ContentSet,
    pub(super) profile: &'a TargetProfile,
    pub(super) files: Files,
    pub(super) limits: Limits,
    pub(super) roots: BTreeMap<String, (String, bool)>,
    pub(super) atlases: BTreeMap<&'static str, BTreeSet<String>>,
    blobs: &'a dyn AssetSource,
    /// Every path that the build looked up, also those that have no file.
    pub(super) consulted: RefCell<BTreeSet<Key>>,
    /// Those whose file went into the build.
    pub(super) used: RefCell<BTreeSet<Key>>,
    pub(super) plan: Plan,
    pub(super) rigs: BTreeMap<ContentId, RuntimeRig>,
    /// Authored bone names of each rig, repeats included.
    pub(super) bones: BTreeMap<ContentId, Vec<String>>,
    /// Clips and named bones of each animated rig, for the servers.
    pub(super) motions: BTreeMap<ContentId, RigMotion>,
    pub(super) glyph_advances: GlyphAdvances,
    pub(super) font_textures: BTreeMap<String, Bitmap>,
    pub(super) recordings: BTreeMap<AssetHash, Recording>,
    /// Recordings already in [`Self::files`], by file name.
    recorded: BTreeMap<String, AssetHash>,
    pub(super) warnings: Vec<Diagnostic>,
    size: u64,
}

fn limit(path: &str) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::LimitExceeded,
        path,
        "Pack exceeds a target size or count limit",
    )
}

pub(super) fn invalid(path: &str, error: assets::Diagnostics) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::InvalidAsset, path, error.message)
}

/// Convert a namespaced authored file to the Java resource name, without
/// duplicating an existing directory prefix or extension.
pub(super) fn location(key: &Key, folder: &str, suffix: &str) -> String {
    let path = key.path().strip_prefix(folder).unwrap_or(key.path());
    let path = path.strip_suffix(suffix).unwrap_or(path);
    format!("{}:{path}", key.namespace())
}

pub(super) fn file(resource: &str, folder: &str, suffix: &str) -> String {
    let (namespace, name) = resource.split_once(':').unwrap_or(("minecraft", resource));
    format!("assets/{namespace}/{folder}/{name}{suffix}")
}

/// Apply the same collision and expansion limits to each client archive.
pub(super) fn put(
    files: &mut Files,
    size: &mut u64,
    profile: &TargetProfile,
    name: String,
    bytes: Vec<u8>,
    path: &str,
) -> Result<(), Diagnostic> {
    if let Some(prior) = files.get(&name) {
        if prior != &bytes {
            return Err(Diagnostic::error(
                DiagnosticCode::OutputConflict,
                path,
                format!("Multiple resources generate {name}"),
            ));
        }
        return Ok(());
    }
    *size += bytes.len() as u64;
    if *size > profile.max_bytes
        || files.len() >= profile.max_files
        || name.len() > u16::MAX as usize
    {
        return Err(limit(path));
    }
    files.insert(name, bytes);
    Ok(())
}

impl<'a> Renderer<'a> {
    pub(super) fn new(
        content: &'a ContentSet,
        blobs: &'a dyn AssetSource,
        profile: &'a TargetProfile,
        plan: Plan,
    ) -> Self {
        Self {
            content,
            blobs,
            consulted: RefCell::default(),
            used: RefCell::default(),
            profile,
            plan,
            rigs: BTreeMap::new(),
            bones: BTreeMap::new(),
            motions: BTreeMap::new(),
            glyph_advances: BTreeMap::new(),
            font_textures: BTreeMap::new(),
            recordings: BTreeMap::new(),
            recorded: BTreeMap::new(),
            warnings: Vec::new(),
            files: BTreeMap::new(),
            limits: Limits::default(),
            size: 0,
            roots: BTreeMap::new(),
            atlases: BTreeMap::new(),
        }
    }

    pub(super) fn read(
        &self,
        asset: &AssetRef,
        path: &str,
        missing: DiagnosticCode,
    ) -> Result<Vec<u8>, Diagnostic> {
        let invalid = || {
            Diagnostic::error(
                DiagnosticCode::InvalidAsset,
                path,
                "Blob digest does not match the snapshot",
            )
        };
        self.consulted.borrow_mut().insert(asset.path.clone());
        self.used.borrow_mut().insert(asset.path.clone());
        let id = asset.hash.to_string().parse().map_err(|_| invalid())?;
        let bytes = self
            .blobs
            .read(id)
            .map_err(|e| match e {
                atoll_store::BlobError::Corrupt => invalid(),
                _ => Diagnostic::error(
                    DiagnosticCode::Storage,
                    path,
                    "Cannot read asset from storage",
                ),
            })?
            .ok_or_else(|| {
                Diagnostic::error(missing, path, format!("Missing blob for {}", asset.path))
            })?;
        if bytes.len() > self.limits.max_bytes {
            return Err(limit(path));
        }
        if BlobId::digest(&bytes) != id {
            return Err(invalid());
        }
        Ok(bytes)
    }

    pub(super) fn put(
        &mut self,
        name: String,
        bytes: Vec<u8>,
        path: &str,
    ) -> Result<(), Diagnostic> {
        put(
            &mut self.files,
            &mut self.size,
            self.profile,
            name,
            bytes,
            path,
        )
    }

    pub(super) fn json(
        &mut self,
        name: String,
        value: &Value,
        path: &str,
    ) -> Result<(), Diagnostic> {
        self.put(name, canonical_json(value)?, path)
    }

    pub(super) fn generate(&mut self) -> Result<(), Diagnostic> {
        let major = self.profile.pack_format;
        let version = [major, self.profile.minor];
        let meta = match self.profile.target {
            Target::Java26_4_1 => {
                json!({"description":"Atoll","min_format":version,"max_format":version})
            }
            Target::Java1_21_4 => json!({"description":"Atoll","pack_format":major}),
        };
        self.json("pack.mcmeta".into(), &json!({"pack":meta}), "/target")?;

        let mut events = BTreeMap::new();
        let mut models = BTreeMap::new();
        let entries: BTreeMap<_, _> = self
            .content
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| (entry.id, (i, entry)))
            .collect();
        let slots: BTreeMap<_, _> = self
            .plan
            .allocations
            .blocks
            .assignments
            .iter()
            .filter(|a| !a.retired)
            .map(|a| ((a.id, a.when.clone()), a.slot))
            .collect();
        for (id, (index, entry)) in &entries {
            let path = format!("/entries/{index}/definition/data");
            let key = &entry.key;
            let empty = BTreeMap::new();
            let appearance = match &entry.definition {
                // An item without a model keeps its base material's look and
                // gets no selector, model or item definition in the pack.
                Definition::Item(item) => item.model.as_ref().map(|model| (model, &empty, "item")),
                Definition::Furniture(furniture) => Some((&furniture.model, &empty, "furniture")),
                Definition::Rig(rig) => Some((&rig.model, &rig.textures, "rig")),
                _ => None,
            };
            if let Some((source, bindings, kind)) = appearance {
                let pointer = format!("{path}/model");
                let bytes = self.read(source, &pointer, DiagnosticCode::UnresolvedModel)?;
                // Use the importer's own bounded parser for .bbmodel projects,
                // including deeper outliners and embedded texture payloads.
                let java_model = if source.path.path().ends_with(".bbmodel") {
                    None
                } else {
                    let value =
                        assets::json::parse(&bytes, &self.limits, self.limits.max_json_nodes)
                            .map_err(|e| invalid(&pointer, e))?;
                    (value.get("meta").is_none() && value.get("outliner").is_none())
                        .then_some(value)
                };
                let key_path = format!("/entries/{index}/key");
                let Some(value) = java_model else {
                    let selector = (kind == "item")
                        .then(|| self.plan.item(*id, key, &key_path))
                        .transpose()?;
                    self.blockbench(*id, selector.as_ref(), source, bindings, &bytes, &path)?;
                    continue;
                };
                let selector = self.plan.item(*id, key, &key_path)?;
                let mut model = format!("{}:{kind}/{}", selector.namespace(), selector.path());
                if kind == "rig" {
                    model.push_str("/root");
                }
                self.model(value, bindings, &model, &path, true)?;
                self.item(selector.as_str(), &model, &path)?;
                continue;
            }
            match &entry.definition {
                Definition::Block(block) => {
                    let default = BTreeMap::new();
                    let mut appearances =
                        vec![(&default, &block.model, block.rotation, path.clone())];
                    let base = if key.namespace() == "minecraft" {
                        format!("atoll:block/{id}").to_ascii_lowercase()
                    } else {
                        format!("{}:block/{}", key.namespace(), key.path())
                    };
                    for (i, variant) in block.variants.iter().enumerate() {
                        let rotation = variant.rotation.unwrap_or(block.rotation);
                        if let Some(model) = &variant.model {
                            appearances.push((
                                &variant.when,
                                model,
                                rotation,
                                format!("{path}/variants/{i}"),
                            ));
                        } else if variant.rotation.is_some() {
                            models.insert(
                                (*id, variant.when.clone()),
                                carriers::application(&base, rotation),
                            );
                        }
                    }
                    for (when, source, rotation, pointer) in appearances {
                        let slot = slots[&(*id, when.clone())];
                        let display = block.carrier == CarrierFamily::DisplayEntity;
                        let mut model = base.clone();
                        if !when.is_empty() {
                            model.push_str(&format!("/variant_{slot}"));
                        }
                        let asset_path = format!("{pointer}/model");
                        let bytes =
                            self.read(source, &asset_path, DiagnosticCode::UnresolvedModel)?;
                        let value =
                            assets::json::parse(&bytes, &self.limits, self.limits.max_json_nodes)
                                .map_err(|e| invalid(&asset_path, e))?;
                        self.model(value, &block.textures, &model, &pointer, display)?;
                        if display {
                            self.item(&format!("atoll:display/{slot}"), &model, &pointer)?;
                        }
                        models.insert((*id, when.clone()), carriers::application(&model, rotation));
                    }
                }
                Definition::Npc(npc) => {
                    if let Some(skin) = &npc.skin {
                        self.skin(skin, &format!("{path}/skin"))?;
                    }
                }
                Definition::Font(font) => self.font(*id, key, font, &path)?,
                Definition::Sound(sound) => {
                    let event = self.sound(sound, key, &path, |id| &entries[&id].1.key)?;
                    let catalog = events.entry(key.namespace()).or_insert_with(|| json!({}));
                    catalog[key.path()] = event;
                }
                _ => {}
            }
        }
        self.hud_fonts(&entries)?;
        for (namespace, catalog) in events {
            self.json(
                format!("assets/{namespace}/sounds.json"),
                &catalog,
                "/entries",
            )?;
        }
        for (name, value) in carriers::blockstates(&self.plan.allocations.blocks, &models, major) {
            self.json(name, &value, "/entries")?;
        }
        Ok(())
    }

    pub(super) fn item(
        &mut self,
        selector: &str,
        model: &str,
        path: &str,
    ) -> Result<(), Diagnostic> {
        self.json(
            file(selector, "items", ".json"),
            &json!({
                "model":{"type":"minecraft:model", "model": model}
            }),
            path,
        )
    }

    // The client maps a skin onto the player model by fixed pixel positions.
    fn skin(&mut self, skin: &AssetRef, path: &str) -> Result<(), Diagnostic> {
        let bytes = self.read(skin, path, DiagnosticCode::MissingAsset)?;
        let kind = DeclaredKind::Texture {
            purpose: TexturePurpose::General,
            mcmeta: None,
        };
        let (_, metadata) =
            assets::image::validate(&bytes, kind, &self.limits).map_err(|e| invalid(path, e))?;
        if !matches!(&metadata, AssetMetadata::Texture { image, .. }
            if (image.width, image.height) == (64, 64))
        {
            return Err(Diagnostic::error(
                DiagnosticCode::InvalidAsset,
                path,
                "An NPC skin must be 64 by 64 pixels",
            ));
        }
        let name = file(&Npc::texture(skin), "textures", ".png");
        self.put(name, bytes, path)
    }

    fn sound(
        &mut self,
        sound: &Sound,
        event: &Key,
        path: &str,
        key: impl Fn(ContentId) -> &'a Key,
    ) -> Result<Value, Diagnostic> {
        let mut variants = Vec::new();
        for (i, variant) in sound.variants.iter().enumerate() {
            let mut value =
                json!({"weight":variant.weight,"volume":variant.volume,"pitch":variant.pitch});
            match &variant.source {
                SoundSource::File {
                    asset,
                    stream,
                    preload,
                    attenuation_distance,
                } => {
                    let pointer = format!("{path}/variants/{i}/source/asset");
                    let name = location(&asset.path, "sounds/", ".ogg");
                    // A release with many sounds needs the name, not only an index.
                    let named = |mut finding: Diagnostic| {
                        finding.message = format!("{event}, {}: {}", asset.path, finding.message);
                        finding
                    };
                    let target = file(&name, "sounds", ".ogg");
                    // Thousands of variants can share one large recording.
                    if self.recorded.get(&target) != Some(&asset.hash) {
                        let bytes = self
                            .read(asset, &pointer, DiagnosticCode::MissingAsset)
                            .map_err(named)?;
                        let audio = assets::sound::validate(&bytes, &self.limits)
                            .map_err(|e| named(invalid(&pointer, e)))?;
                        self.recordings.insert(
                            asset.hash.clone(),
                            Recording {
                                duration_ms: audio.duration_ms,
                                channels: audio.channels,
                            },
                        );
                        self.put(target.clone(), bytes, &pointer).map_err(named)?;
                        self.recorded.insert(target, asset.hash.clone());
                    }
                    value["name"] = json!(name);
                    value["stream"] = json!(stream);
                    value["preload"] = json!(preload);
                    if let Some(distance) = attenuation_distance {
                        value["attenuation_distance"] = json!(distance);
                    }
                }
                SoundSource::Event { sound } => {
                    value["type"] = json!("event");
                    value["name"] = json!(key(*sound));
                }
            }
            variants.push(value);
        }
        let mut event = json!({"sounds":variants});
        if let Some(subtitle) = &sound.subtitle {
            event["subtitle"] = json!(subtitle);
        }
        Ok(event)
    }

    pub(super) fn texture(
        &mut self,
        asset: &AssetRef,
        path: &str,
        purpose: TexturePurpose,
    ) -> Result<String, Diagnostic> {
        let resource = location(&asset.path, "textures/", ".png");
        let name = file(&resource, "textures", ".png");
        let bytes = self.read(asset, path, DiagnosticCode::MissingTexture)?;
        let sidecar = self.texture_meta(asset);
        self.write_texture(name, bytes, sidecar.as_ref(), path, purpose)?;
        Ok(resource)
    }

    pub(super) fn texture_meta(&self, asset: &AssetRef) -> Option<AssetRef> {
        let meta_key = format!("{}.mcmeta", asset.path);
        self.binding(&meta_key).or_else(|| {
            (!asset.path.path().ends_with(".png"))
                .then(|| self.binding(&format!("{}.png.mcmeta", asset.path)))
                .flatten()
        })
    }

    pub(super) fn write_texture(
        &mut self,
        name: String,
        bytes: Vec<u8>,
        sidecar: Option<&AssetRef>,
        path: &str,
        purpose: TexturePurpose,
    ) -> Result<(), Diagnostic> {
        let meta = sidecar
            .map(|sidecar| self.read(sidecar, path, DiagnosticCode::MissingAsset))
            .transpose()?;
        let kind = DeclaredKind::Texture {
            purpose,
            mcmeta: meta.as_deref(),
        };
        assets::image::validate(&bytes, kind, &self.limits).map_err(|e| invalid(path, e))?;
        if let Some(meta) = meta {
            let value = assets::json::parse(&meta, &self.limits, self.limits.max_json_nodes)
                .map_err(|e| invalid(path, e))?;
            self.json(format!("{name}.mcmeta"), &value, path)?;
        }
        self.put(name, bytes, path)
    }

    pub(super) fn binding(&self, name: &str) -> Option<AssetRef> {
        let path = name.parse::<Key>().ok()?;
        self.consulted.borrow_mut().insert(path.clone());
        let hash = self.content.assets.get(&path)?.clone();
        Some(AssetRef { path, hash })
    }

    pub(super) fn merge(&mut self, overlays: &[Overlay]) -> Result<(), Diagnostic> {
        let mut total = 0u64;
        let mut protected = BTreeMap::new();
        for (index, (name, bytes)) in overlays.iter().flat_map(|o| &o.files).enumerate() {
            total += bytes.len() as u64;
            if total > self.profile.max_bytes
                || index >= self.profile.max_files
                || name.len() > u16::MAX as usize
            {
                return Err(limit("/overlays"));
            }
            if layers::shader_file(name) {
                return Err(Diagnostic::error(
                    DiagnosticCode::InvalidOverlay,
                    "/overlays",
                    "Supply tested shaders in an optional shader layer",
                ));
            }
            // A valid model can still erase the release's custom selectors or
            // the reserved equivalents for displaced vanilla mushroom faces.
            if (name.starts_with("assets/minecraft/blockstates/")
                || name.starts_with("assets/atoll/models/block/carrier/")
                || self.font_textures.contains_key(name))
                && let Some(generated) = self.files.get(name)
            {
                protected.insert(name, BlobId::digest(generated));
            }
        }
        // Choose the client entry points first. Their models may come from
        // either the snapshot or an imported pack.
        let is_entry = |name: &str| {
            matches!(name.split('/').nth(2), Some("items" | "blockstates"))
                && name.starts_with("assets/")
                && name.ends_with(".json")
        };
        let fonts = self
            .files
            .keys()
            .filter(|name| name.split('/').nth(2) == Some("font"))
            .cloned()
            .collect();
        overlay::merge_where(&mut self.files, overlays, &fonts, is_entry)?;
        self.resolve_models(overlays)?;
        for (atlas, resources) in std::mem::take(&mut self.atlases) {
            let sources: Vec<_> = resources
                .into_iter()
                .map(|name| json!({"type":"minecraft:single","resource":name}))
                .collect();
            self.json(
                format!("assets/minecraft/atlases/{atlas}.json"),
                &json!({"sources":sources}),
                "/entries",
            )?;
        }
        overlay::merge_where(&mut self.files, overlays, &fonts, |name| !is_entry(name))?;
        // Version-specific subdirectories are invisible to the merge
        // above, but can shadow any measured provider or texture in-game.
        if !fonts.is_empty()
            && self.files.keys().any(|name| {
                vanilla_font(name)
                    || name.match_indices("/assets/").any(|(offset, _)| {
                        let nested = &name[offset + 1..];
                        vanilla_font(nested)
                            || fonts.contains(nested)
                            || self.font_textures.contains_key(nested)
                    })
            })
        {
            return Err(Diagnostic::error(
                DiagnosticCode::OverlayConflict,
                "/overlays",
                "Overlay changes measured vanilla or generated font resources",
            ));
        }
        for (name, digest) in protected {
            if BlobId::digest(&self.files[name]) != digest {
                return Err(Diagnostic::error(
                    DiagnosticCode::OverlayConflict,
                    "/overlays",
                    format!("Overlay replaces a protected pack resource in {name}"),
                ));
            }
        }
        self.size = self.files.values().map(|v| v.len() as u64).sum();
        if self.files.len() > self.profile.max_files || self.size > self.profile.max_bytes {
            return Err(limit("/pack"));
        }
        Ok(())
    }
}
