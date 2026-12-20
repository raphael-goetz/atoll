//! Separate downloads keep their own ZIP identity, independent of registry
//! revisions, stack position and the bytes of other layers.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{AssetHash, AssetRef, ContentId, ContentSet, Definition, Key, Severity};
use serde::{Deserialize, Serialize};

use super::{
    Diagnostic, DiagnosticCode, Files, PackManifest, Target,
    render::{self, Renderer},
};
use crate::assets::TexturePurpose;

/// An optional download. The base is named `base` and always has order zero.
/// At most 31 other layers may follow it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionalLayer {
    /// Unique name of 1–64 lowercase ASCII letters, digits, underscores or hyphens.
    pub name: String,
    /// Names of earlier layers needed to use these assets.
    pub dependencies: Vec<String>,
    /// Resources to put in this ZIP.
    pub assets: LayerAssets,
}

/// Resources that can be delivered separately without breaking base models.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "textures", rename_all = "snake_case")]
pub enum LayerAssets {
    /// Move all namespaces' sounds.json and sounds/ trees together.
    Audio,
    /// Map client texture locations (e.g. `demo:item/bell`) to alternate PNG
    /// bindings in the snapshot. Include `base` as a dependency for custom
    /// sprites. Declining a reskin leaves the base texture intact.
    Cosmetics(BTreeMap<Key, Key>),
    /// Isolated opt-in shader resources. Never merged into the base ZIP.
    Shaders(ShaderProfile),
}

/// A build worker's compatibility record for the exact bytes it has tested.
/// There are no implicitly supported targets or built-in shader profiles.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderProfile {
    /// Compile only for these client profiles.
    pub tested_targets: BTreeSet<Target>,
    /// Asset bindings, e.g. `minecraft:shaders/core/rendertype_text.vsh`.
    pub files: BTreeMap<Key, AssetHash>,
}

fn shader_resource(path: &str) -> bool {
    path.starts_with("shaders/") || path.starts_with("post_effect/")
}

// Check nested overlay directories too. A pack.mcmeta entry could otherwise
// activate a second assets/ tree outside the normal resource hierarchy.
pub(super) fn shader_file(path: &str) -> bool {
    path.match_indices("assets/").any(|(index, prefix)| {
        (index == 0 || path[..index].ends_with('/'))
            && path[index + prefix.len()..]
                .split_once('/')
                .is_some_and(|(_, resource)| shader_resource(resource))
    })
}

fn check_count(count: usize) -> Result<(), Diagnostic> {
    if count > 31 {
        return Err(invalid(
            "/layers",
            "At most 32 packs can be offered together",
        ));
    }
    Ok(())
}

pub(super) fn select<'a>(
    layers: &'a [OptionalLayer],
    target: Target,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Vec<&'a OptionalLayer>, Diagnostic> {
    check_count(layers.len())?;
    let mut selected = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        if let LayerAssets::Shaders(profile) = &layer.assets
            && !profile.tested_targets.contains(&target)
        {
            warnings.push(Diagnostic {
                severity: Severity::Warning,
                code: DiagnosticCode::UnsupportedFeature,
                path: format!("/layers/{index}/assets"),
                message: "Omitted shader layer without a test record for this target".into(),
            });
        } else {
            selected.push(layer);
        }
    }
    Ok(selected)
}

fn shader_path(key: &Key) -> String {
    format!("assets/{}/{}", key.namespace(), key.path())
}

impl PackManifest {
    pub(super) fn valid_shaders(&self, content: &ContentSet) -> bool {
        if self.files.keys().any(|name| shader_file(name)) {
            return false;
        }
        let mut found = 0;
        for layer in &self.layers {
            let Some(profile) = self.shader_profiles.get(&layer.delivery.name) else {
                if layer.files.keys().any(|name| shader_file(name)) {
                    return false;
                }
                continue;
            };
            found += 1;
            if !profile.tested_targets.contains(&self.target.target)
                || profile.files.is_empty()
                || layer.files.len() != profile.files.len() + 1
                || !layer
                    .delivery
                    .dependencies
                    .iter()
                    .any(|name| name == "base")
                || profile.files.iter().any(|(key, hash)| {
                    !shader_resource(key.path())
                        || content.assets.get(key) != Some(hash)
                        || layer
                            .files
                            .get(&shader_path(key))
                            .is_none_or(|file| file.blake3.to_string() != hash.to_string())
                })
            {
                return false;
            }
        }
        found == self.shader_profiles.len()
    }
}

/// A plain-text presentation that needs no downloaded models, glyphs or fonts.
/// The runtime keeps the logical ID and its associated behavior.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VanillaFallback {
    /// The active content entry to display.
    pub id: ContentId,
    /// Optional pack whose absence selects this representation.
    pub layer: String,
    /// Namespaced vanilla material, e.g. `minecraft:paper`.
    pub material: Key,
    /// Readable label, up to 256 UTF-8 bytes.
    pub label: String,
}

fn invalid(path: impl Into<String>, message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::InvalidLayer, path, message)
}

/// Item models are always in the base ZIP. The authored fallback must agree
/// with any independently supplied layer configuration for that item.
pub(super) fn fallbacks(
    content: &ContentSet,
    required: bool,
    configured: &[VanillaFallback],
) -> Result<Vec<VanillaFallback>, Diagnostic> {
    let mut result: BTreeMap<_, _> = configured.iter().map(|f| (f.id, f.clone())).collect();
    if !required {
        for entry in &content.entries {
            let Definition::Item(item) = &entry.definition else {
                continue;
            };
            if let Some(fallback) = &item.fallback {
                let authored = VanillaFallback {
                    id: entry.id,
                    layer: "base".into(),
                    material: fallback.material.clone(),
                    label: fallback.label.clone(),
                };
                if result
                    .get(&entry.id)
                    .is_some_and(|other| other != &authored)
                {
                    return Err(invalid(
                        "/fallbacks",
                        "Layer fallback conflicts with an item definition",
                    ));
                }
                result.insert(entry.id, authored);
            }
        }
    }
    Ok(result.into_values().collect())
}

pub(super) fn validate<'a>(
    content: &ContentSet,
    required: bool,
    layers: impl ExactSizeIterator<Item = (&'a str, &'a [String])>,
    fallbacks: &[VanillaFallback],
) -> Result<(), Diagnostic> {
    check_count(layers.len())?;
    let mut names = BTreeSet::from(["base"]);
    for (i, (name, dependencies)) in layers.enumerate() {
        if !(1..=64).contains(&name.len())
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
            || names.contains(name)
        {
            return Err(invalid(
                format!("/layers/{i}/name"),
                "Invalid or duplicate layer name",
            ));
        }
        let mut seen = BTreeSet::new();
        if dependencies.len() > names.len()
            || dependencies
                .iter()
                .any(|d| !names.contains(d.as_str()) || !seen.insert(d))
        {
            return Err(invalid(
                format!("/layers/{i}/dependencies"),
                "Dependencies must be distinct earlier layers",
            ));
        }
        names.insert(name);
    }
    if fallbacks.is_empty() {
        return Ok(());
    }
    if required {
        names.remove("base");
    }
    // Blocks have typed, collision-checked fallback states. A plain material
    // and label cannot specify their shape or waterlogging.
    let mut active: BTreeSet<_> = content
        .entries
        .iter()
        .filter(|entry| !matches!(entry.definition, Definition::Block(_)))
        .map(|entry| entry.id)
        .collect();
    for (i, fallback) in fallbacks.iter().enumerate() {
        if !active.remove(&fallback.id)
            || !names.contains(fallback.layer.as_str())
            || fallback.material.namespace() != "minecraft"
            || fallback.material.path() == "air"
            || fallback.material.path().contains('/')
            || fallback.material.as_str().len() > 256
            || fallback.label.trim().is_empty()
            || fallback.label.len() > 256
            || fallback.label.chars().any(char::is_control)
        {
            return Err(invalid(
                format!("/fallbacks/{i}"),
                "Expected one vanilla material and plain label per active non-block ID in an optional layer",
            ));
        }
    }
    Ok(())
}

fn is_sound(path: &str) -> bool {
    path.strip_prefix("assets/")
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(_, resource)| resource == "sounds.json" || resource.starts_with("sounds/"))
}

impl Renderer<'_> {
    /// Keep the aggregate budget from the merged base, charging only additional
    /// resources. Moving audio does not charge those bytes twice.
    pub(super) fn split(&mut self, layers: &[&OptionalLayer]) -> Result<Vec<Files>, Diagnostic> {
        let mut base = std::mem::take(&mut self.files);
        let mut count = base.len();
        let mut output = Vec::with_capacity(layers.len());
        for (index, layer) in layers.iter().enumerate() {
            let path = format!("/layers/{index}/assets");
            match &layer.assets {
                LayerAssets::Audio => {
                    self.files
                        .extend(base.extract_if(.., |name, _| is_sound(name)));
                }
                LayerAssets::Cosmetics(textures) => {
                    for (target, source) in textures {
                        let name = render::file(target.as_str(), "textures", ".png");
                        if self.font_textures.contains_key(&name)
                            || (base.contains_key("assets/atoll/font/space.json")
                                && super::fonts::vanilla_font(&name))
                        {
                            return Err(invalid(
                                &path,
                                "Cosmetics cannot replace a measured bitmap",
                            ));
                        }
                        if target.namespace() != "minecraft"
                            && (!base.contains_key(&name)
                                || !layer.dependencies.iter().any(|d| d == "base"))
                        {
                            return Err(invalid(
                                &path,
                                "Custom reskins require an existing base sprite and an explicit base dependency",
                            ));
                        }
                        let hash = self.content.assets.get(source).ok_or_else(|| {
                            Diagnostic::error(
                                DiagnosticCode::MissingAsset,
                                &path,
                                "Unknown cosmetic texture binding",
                            )
                        })?;
                        let asset = AssetRef {
                            path: source.clone(),
                            hash: hash.clone(),
                        };
                        let bytes = self.read(&asset, &path, DiagnosticCode::MissingTexture)?;
                        let sidecar = self.texture_meta(&asset);
                        let purpose = match target.path().split('/').next() {
                            Some("item") => TexturePurpose::Item,
                            Some("block") => TexturePurpose::Block,
                            _ => TexturePurpose::General,
                        };
                        self.write_texture(name, bytes, sidecar.as_ref(), &path, purpose)?;
                    }
                    count += self.files.len();
                }
                LayerAssets::Shaders(profile) => {
                    if !layer.dependencies.iter().any(|name| name == "base") {
                        return Err(invalid(&path, "Shader layers require the shader-free base"));
                    }
                    for (key, hash) in &profile.files {
                        if !shader_resource(key.path())
                            || self.content.assets.get(key) != Some(hash)
                        {
                            return Err(invalid(
                                &path,
                                "Expected a tested shader binding from this snapshot",
                            ));
                        }
                        let asset = AssetRef {
                            path: key.clone(),
                            hash: hash.clone(),
                        };
                        let bytes = self.read(&asset, &path, DiagnosticCode::MissingAsset)?;
                        self.put(shader_path(key), bytes, &path)?;
                    }
                    count += self.files.len();
                }
            }
            if self.files.is_empty() {
                return Err(invalid(path, "Layer contains no resources"));
            }
            count += 1;
            if count > self.profile.max_files {
                return Err(Diagnostic::error(
                    DiagnosticCode::LimitExceeded,
                    path,
                    "Too many pack files",
                ));
            }
            let metadata = base
                .get("pack.mcmeta")
                .ok_or_else(|| invalid(&path, "Missing pack metadata"))?;
            self.put("pack.mcmeta".into(), metadata.clone(), &path)?;
            output.push(std::mem::take(&mut self.files));
        }
        self.files = base;
        Ok(output)
    }
}
