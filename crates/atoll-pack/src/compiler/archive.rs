use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Write};

use atoll_content::{
    AssetHash, BlockRegistry, ContentId, ContentSet, Definition, Furniture, GlyphAdvances,
    HudRegistry, ItemComponents, ItemFallback, ItemRegistry, Key, Mob, Recording, SCHEMA_VERSION,
    Scene, Severity, SoundArea, SoundError, SoundRegistry,
};
use atoll_model::{AnimationClip, RigNode, RuntimeDisplay, RuntimeRig};
use atoll_store::BlobId;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use zip::{CompressionMethod, DateTime, System, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{
    Allocations, CompileOptions, Diagnostic, DiagnosticCode, Files, LayerAssets, OptionalLayer,
    ShaderProfile, TargetProfile, VanillaFallback, canonical_json, layers,
    render::{Renderer, file},
};

// Increment when archive or registry generation changes independently of the
// workspace version. Revision 6 changed atlas generation. Revision 7 adds
// optional skin images for native player profiles. Keep earlier artifacts
// byte-identical when no such images are included.
const COMPILER_REVISION: u32 = 7;

// Step 33 records predate the versioned stack. Keep their allocations readable
// for a rebuild, but only accept registries binding all downloads for hosting.
fn legacy_revision() -> u32 {
    1
}

fn legacy_required() -> bool {
    true
}

/// Content address and exact byte length of an artifact or archive member.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Artifact {
    /// Lowercase BLAKE3 storage address.
    #[schemars(with = "String")]
    pub blake3: BlobId,
    /// Number of bytes before any further compression.
    pub size: u64,
}

impl Artifact {
    pub(super) fn new(bytes: &[u8]) -> Self {
        Self {
            blake3: BlobId::digest(bytes),
            size: bytes.len() as u64,
        }
    }
}

/// One immutable ZIP in a release's low-to-high priority stack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PackLayer {
    /// Unique name within the release.
    pub name: String,
    /// Zero-based push order, starting with `base`.
    pub order: u32,
    /// Whether this layer gates dependent content.
    pub required: bool,
    /// Earlier layers needed to use these resources.
    pub dependencies: Vec<String>,
    /// Storage address and exact download size.
    pub pack: Artifact,
    /// Forty lowercase hexadecimal digits for Java delivery.
    pub sha1: String,
}

impl PackLayer {
    fn base(pack: Artifact, sha1: String, required: bool) -> Self {
        Self {
            name: "base".into(),
            order: 0,
            required,
            dependencies: Vec::new(),
            pack,
            sha1,
        }
    }
}

/// Verification record for an optional download.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayerManifest {
    /// Ordering, dependencies and download hashes.
    pub delivery: PackLayer,
    /// ZIP member names and hashes of the uncompressed files.
    pub files: BTreeMap<String, Artifact>,
}

/// Server-side build record. Hashes of the ZIP live outside the ZIP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackManifest {
    /// Companion resources and private index for a dual-edition build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bedrock: Option<super::bedrock::BedrockManifest>,
    /// Keep reservations if a Bedrock-only capacity limit prevented a download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bedrock_omission: Option<super::bedrock::BedrockOmission>,
    /// Selected profile, capabilities and budgets.
    pub target: TargetProfile,
    /// Version of the pack generator.
    pub compiler_version: String,
    /// Generator revision independent of workspace package version.
    #[serde(default = "legacy_revision")]
    pub compiler_revision: u32,
    /// Version of the authored definitions.
    pub schema_version: u32,
    /// Canonical snapshot digest, including the files it uses and tombstones.
    pub source_revision: BlobId,
    /// Per-document revision IDs derived from the canonical frozen entries.
    pub content_revisions: BTreeMap<ContentId, BlobId>,
    /// Retain this table for the next release.
    pub allocations: Allocations,
    /// Active custom items' vanilla materials. Retired IDs reserve only selectors.
    #[serde(default)]
    pub item_carriers: BTreeMap<ContentId, Key>,
    /// Baked Blockbench display graphs, keyed by rig or furniture content ID.
    /// Each value uses the shared `atoll_model::RuntimeRig` JSON Schema.
    pub rigs: BTreeMap<ContentId, RuntimeRig>,
    /// Measured advances of active bitmaps, indexed by permanent font ID and glyph name.
    #[serde(default)]
    pub glyph_advances: GlyphAdvances,
    /// Tested shader resources by optional layer name. The base is always shader-free.
    #[serde(default)]
    pub shader_profiles: BTreeMap<String, ShaderProfile>,
    /// Digest of the canonical allocation table.
    pub allocation_revision: BlobId,
    /// Sorted archive paths, with hashes of their uncompressed bytes.
    pub files: BTreeMap<String, Artifact>,
    /// Finished base ZIP.
    pub pack: Artifact,
    /// Canonical server-side definitions and mappings.
    pub registry: Artifact,
    /// Protocol delivery hash of the finished ZIP, as forty lowercase hex digits.
    pub sha1: String,
    /// Whether the base pack is required.
    #[serde(default = "legacy_required")]
    pub required: bool,
    /// Additional downloads in ascending order after the base.
    #[serde(default)]
    pub layers: Vec<LayerManifest>,
    /// Optional content presentations, in permanent ID order.
    #[serde(default)]
    pub fallbacks: Vec<VanillaFallback>,
}

/// Complete, unpublished artifacts for a single target.
#[derive(Debug, PartialEq)]
pub struct CompiledPack {
    /// Companion artifact built from the same frozen inputs by [super::compile_release].
    pub bedrock: Option<super::bedrock::BedrockPack>,
    /// Resource pack ready for storage.
    pub zip: Vec<u8>,
    /// Additional ZIPs ordered as in [`PackManifest::layers`].
    pub layer_zips: Vec<Vec<u8>>,
    /// Canonical JSON of the content set, profile and mappings.
    pub registry: Vec<u8>,
    /// Verification data and retained allocations.
    pub manifest: PackManifest,
    /// Non-blocking diagnostics.
    pub warnings: Vec<Diagnostic>,
    /// Every path that the build looked up in the snapshot's assets. Another
    /// file under one of them, or a file under one that had none, can change
    /// the pack. Any other path cannot.
    pub consulted: BTreeSet<Key>,
    /// Those that the pack or its registry is made from. A texture that a model
    /// lists but shows on no face was only looked up.
    pub used: BTreeSet<Key>,
}

/// What a server needs of an animated model besides its baked graph, so that
/// it never has to read the Blockbench file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RigMotion {
    /// Bone UUID by authored name. A name that several bones share is absent.
    pub bones: BTreeMap<String, String>,
    /// Clips in authored order.
    pub clips: Vec<AnimationClip>,
}

/// One animated model of a release, ready for a server.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseRig {
    /// Baked display graph with the selectors of the pack.
    pub graph: RuntimeRig,
    /// Named bones and clips.
    pub motion: RigMotion,
}

/// A release's animated actors and the scenes that use them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReleaseMobs {
    /// Rigs by permanent ID, including those that no mob uses.
    pub rigs: BTreeMap<ContentId, ReleaseRig>,
    /// Mobs by permanent ID with their keys.
    pub mobs: BTreeMap<ContentId, (Key, Mob)>,
    /// Private timelines by permanent ID with their keys.
    pub scenes: BTreeMap<ContentId, (Key, Scene)>,
}

#[derive(Serialize, Deserialize)]
struct Registry {
    content: ContentSet,
    target: TargetProfile,
    allocations: Allocations,
    item_patches: BTreeMap<ContentId, ItemComponents>,
    rigs: BTreeMap<ContentId, RuntimeRig>,
    // Absent in registries without rigs and in those of earlier compilers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    motions: BTreeMap<ContentId, RigMotion>,
    // Only the figure runtime needs the pixels. Other registry readers skip
    // this field, including every reader in a Java-only world.
    #[serde(skip_deserializing, skip_serializing_if = "BTreeMap::is_empty")]
    npc_skins: BTreeMap<String, String>,
    glyph_advances: GlyphAdvances,
    // Measured lengths by recording. Omitted without sounds, which keeps the
    // registry of every other release byte for byte.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    recordings: BTreeMap<AssetHash, Recording>,
    shader_profiles: BTreeMap<String, ShaderProfile>,
    compiler_version: String,
    compiler_revision: u32,
    schema_version: u32,
    packs: Vec<PackLayer>,
    fallbacks: Vec<VanillaFallback>,
}

pub(crate) fn encode(value: &impl Serialize) -> Result<Vec<u8>, Diagnostic> {
    canonical_json(&serde_json::to_value(value).map_err(packaging)?)
}

fn delivery_hash(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}

pub(super) fn packaging<E>(_: E) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::Packaging,
        "/pack",
        "Cannot encode pack data",
    )
}

fn integrity(path: &str) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::Integrity,
        path,
        "Artifact does not match the manifest",
    )
}

fn revisions(set: &ContentSet) -> Result<BTreeMap<ContentId, BlobId>, Diagnostic> {
    set.entries
        .iter()
        .map(|entry| Ok((entry.id, BlobId::digest(&encode(entry)?))))
        .collect()
}

fn compile_items(
    content: &ContentSet,
    allocations: &Allocations,
    fallbacks: &[VanillaFallback],
) -> Result<ItemRegistry, Diagnostic> {
    // Apply optional base settings to the runtime projection only. Keep the
    // source digests and serialized content tied to the original definitions.
    let base: BTreeMap<_, _> = fallbacks
        .iter()
        .enumerate()
        .filter(|(_, fallback)| fallback.layer == "base")
        .map(|(index, fallback)| (fallback.id, (index, fallback)))
        .collect();
    let mut effective = Cow::Borrowed(content);
    let mut origins = Vec::new();
    if !base.is_empty() {
        for (index, entry) in effective.to_mut().entries.iter_mut().enumerate() {
            if let Definition::Item(item) = &mut entry.definition
                && item.fallback.is_none()
                && let Some(&(source, fallback)) = base.get(&entry.id)
            {
                item.fallback = Some(ItemFallback {
                    material: fallback.material.clone(),
                    label: fallback.label.clone(),
                });
                origins.push((index, source));
            }
        }
    }
    ItemRegistry::compile(&effective, &allocations.item_models).map_err(|error| {
        for (index, source) in origins {
            let prefix = format!("/entries/{index}/definition/data/fallback/");
            if let Some(field) = error.path.strip_prefix(&prefix) {
                return Diagnostic::error(
                    DiagnosticCode::InvalidLayer,
                    format!("/fallbacks/{source}/{field}"),
                    error.message,
                );
            }
        }
        Diagnostic {
            severity: error.severity,
            code: DiagnosticCode::Content(error.code),
            path: error.path,
            message: error.message,
        }
    })
}

pub(super) fn package(
    mut renderer: Renderer<'_>,
    options: &CompileOptions<'_>,
    selected: &[&OptionalLayer],
    mut warnings: Vec<Diagnostic>,
    with_skins: bool,
) -> Result<CompiledPack, Diagnostic> {
    warnings.extend(unplaced(&renderer)?);
    HudRegistry::compile(
        renderer.content,
        &renderer.plan.allocations.glyphs,
        &renderer.glyph_advances,
    )
    .map_err(|error| {
        Diagnostic::error(DiagnosticCode::InvalidAsset, "/entries", error.to_string())
    })?;
    let mut npc_skins = BTreeMap::new();
    let mut skin_budget = renderer.profile.max_bytes;
    if with_skins {
        for entry in &renderer.content.entries {
            if let Definition::Npc(npc) = &entry.definition
                && let Some(skin) = &npc.skin
            {
                let name = atoll_content::Npc::texture(skin);
                let path = file(&name, "textures", ".png");
                let png = renderer
                    .files
                    .get(&path)
                    .ok_or_else(|| integrity("/npc_skins"))?;
                if let std::collections::btree_map::Entry::Vacant(slot) = npc_skins.entry(name) {
                    let Some(remaining) = skin_budget.checked_sub(2 * png.len() as u64) else {
                        npc_skins.clear();
                        warnings.push(skin_limit());
                        break;
                    };
                    skin_budget = remaining;
                    slot.insert(hex::encode(png));
                }
            }
        }
    }
    let split = renderer.split(selected)?;
    let (zip, members) = write_zip(renderer.files)?;
    let base = PackLayer::base(Artifact::new(&zip), delivery_hash(&zip), options.required);
    let mut layers = Vec::with_capacity(split.len());
    let mut layer_zips = Vec::with_capacity(split.len());
    let mut shader_profiles = BTreeMap::new();
    for (index, (files, layer)) in split.into_iter().zip(selected).enumerate() {
        if let LayerAssets::Shaders(profile) = &layer.assets {
            shader_profiles.insert(layer.name.clone(), profile.clone());
        }
        let (bytes, files) = write_zip(files)?;
        let delivery = PackLayer {
            name: layer.name.clone(),
            order: index as u32 + 1,
            required: false,
            dependencies: layer.dependencies.clone(),
            pack: Artifact::new(&bytes),
            sha1: delivery_hash(&bytes),
        };
        layers.push(LayerManifest { delivery, files });
        layer_zips.push(bytes);
    }

    let mut snapshot = renderer.content.clone();
    snapshot.entries.sort_by_key(|entry| entry.id);
    // The caller may offer a whole library. Servers read the registry, so it
    // names only what this content uses.
    let mut consulted = renderer.consulted.into_inner();
    let mut used = renderer.used.into_inner();
    for node in snapshot.analyze().0.nodes.into_values() {
        used.extend(node.assets.into_iter().map(|asset| asset.path));
    }
    consulted.extend(used.iter().cloned());
    snapshot.assets.retain(|path, _| used.contains(path));
    // Selectors are sets. Preserve order in model layers, sound variants, HUDs, etc.
    for entry in &mut snapshot.entries {
        if let Definition::Block(block) = &mut entry.definition {
            block.variants.sort_by(|a, b| a.when.cmp(&b.when));
        }
    }
    let source_revision = BlobId::digest(&encode(&snapshot)?);
    let content_revisions = revisions(&snapshot)?;
    let allocations = renderer.plan.allocations;
    let allocation_revision = BlobId::digest(&encode(&allocations)?);
    let fallbacks = layers::fallbacks(&snapshot, options.required, options.fallbacks)?;
    let items = compile_items(&snapshot, &allocations, options.fallbacks)?;
    let item_carriers = items
        .iter()
        .map(|entry| (entry.id, entry.item.material.clone()))
        .collect();
    let item_patches = items
        .iter()
        .map(|entry| (entry.id, entry.patch.clone()))
        .collect();
    let mut data = Registry {
        content: snapshot,
        target: renderer.profile.clone(),
        allocations,
        item_patches,
        rigs: renderer.rigs,
        motions: renderer.motions,
        glyph_advances: renderer.glyph_advances,
        recordings: renderer.recordings,
        shader_profiles,
        compiler_version: env!("CARGO_PKG_VERSION").into(),
        compiler_revision: if npc_skins.is_empty() {
            6
        } else {
            COMPILER_REVISION
        },
        npc_skins,
        schema_version: SCHEMA_VERSION,
        packs: std::iter::once(base.clone())
            .chain(layers.iter().map(|layer| layer.delivery.clone()))
            .collect(),
        fallbacks,
    };
    let mut registry = encode(&data)?;
    if !data.npc_skins.is_empty() && registry.len() as u64 > data.target.max_bytes {
        warnings.push(skin_limit());
        data.npc_skins.clear();
        data.compiler_revision = 6;
        registry = encode(&data)?;
    }
    let manifest = PackManifest {
        bedrock: None,
        bedrock_omission: None,
        target: data.target,
        compiler_version: data.compiler_version,
        compiler_revision: data.compiler_revision,
        schema_version: data.schema_version,
        source_revision,
        content_revisions,
        allocations: data.allocations,
        item_carriers,
        rigs: data.rigs,
        glyph_advances: data.glyph_advances,
        shader_profiles: data.shader_profiles,
        allocation_revision,
        files: members,
        pack: base.pack,
        registry: Artifact::new(&registry),
        sha1: base.sha1,
        required: base.required,
        layers,
        fallbacks: data.fallbacks,
    };
    Ok(CompiledPack {
        bedrock: None,
        zip,
        layer_zips,
        registry,
        manifest,
        warnings,
        consulted,
        used,
    })
}

// The client fades only mono recordings with distance. A stereo one plays at
// full volume everywhere in the radius, which is rarely what a point means.
fn unplaced(renderer: &Renderer<'_>) -> Result<Vec<Diagnostic>, Diagnostic> {
    let sounds =
        SoundRegistry::compile(renderer.content, &renderer.recordings).map_err(|error| {
            let code = match error {
                SoundError::Crowded { .. } | SoundError::Chunks { .. } => {
                    DiagnosticCode::LimitExceeded
                }
                _ => DiagnosticCode::InvalidAsset,
            };
            Diagnostic::error(code, "/entries", error.to_string())
        })?;
    let entries = renderer.content.entries.iter().enumerate();
    Ok(entries
        .filter_map(|(index, entry)| {
            let Definition::SoundEmitter(emitter) = &entry.definition else {
                return None;
            };
            let sound = sounds.sound(emitter.sound.content_id()?)?;
            let point = matches!(emitter.area, SoundArea::Point { .. });
            (point && sound.stereo).then(|| Diagnostic {
                severity: Severity::Warning,
                code: DiagnosticCode::UnsupportedFeature,
                path: format!("/entries/{index}/definition/data/sound"),
                message: format!(
                    "{} is a stereo recording. The client does not fade it with distance",
                    sound.key
                ),
            })
        })
        .collect())
}

pub(super) fn write_zip(files: Files) -> Result<(Vec<u8>, BTreeMap<String, Artifact>), Diagnostic> {
    let options = SimpleFileOptions::DEFAULT
        .system(System::Unix)
        .unix_permissions(0o644)
        .last_modified_time(DateTime::DEFAULT)
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6));
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let mut members = BTreeMap::new();
    for (name, bytes) in files {
        archive.start_file(&name, options).map_err(packaging)?;
        archive.write_all(&bytes).map_err(packaging)?;
        members.insert(name, Artifact::new(&bytes));
    }
    Ok((archive.finish().map_err(packaging)?.into_inner(), members))
}

impl CompiledPack {
    /// Downloads in exactly the order returned by [`PackManifest::packs`].
    pub fn zips(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(self.zip.as_slice()).chain(self.layer_zips.iter().map(Vec::as_slice))
    }

    /// Validate every ZIP and its binding to the registry before staging.
    pub fn verify(&self) -> Result<(), Diagnostic> {
        self.manifest
            .verify_all(&self.zips().collect::<Vec<_>>(), &self.registry)?;
        if self.manifest.bedrock_omission.is_some() && self.manifest.bedrock.is_some() {
            return Err(integrity("/bedrock"));
        }
        match (&self.bedrock, &self.manifest.bedrock) {
            (None, None) => Ok(()),
            (Some(pack), Some(meta)) if meta.source_revision == self.manifest.source_revision => {
                let data: Registry =
                    serde_json::from_slice(&self.registry).map_err(|_| integrity("/registry"))?;
                pack.verify(meta, &data.content)
            }
            _ => Err(integrity("/bedrock")),
        }
    }
}

impl PackManifest {
    /// Ordered delivery descriptors including the base at index zero.
    pub fn packs(&self) -> impl Iterator<Item = PackLayer> {
        std::iter::once(PackLayer::base(
            self.pack.clone(),
            self.sha1.clone(),
            self.required,
        ))
        .chain(self.layers.iter().map(|layer| layer.delivery.clone()))
    }

    /// Verify a single-pack release. Split releases require [`Self::verify_all`].
    pub fn verify(&self, zip: &[u8], registry: &[u8]) -> Result<(), Diagnostic> {
        self.verify_all(&[zip], registry)
    }

    /// Check retained artifacts against this trusted build record before promotion.
    /// The delivery hash is for the Java protocol. Storage integrity uses BLAKE3.
    pub fn verify_all(&self, zips: &[&[u8]], registry: &[u8]) -> Result<(), Diagnostic> {
        if self.target != self.target.target.profile() {
            return Err(integrity("/target"));
        }
        if zips.len() != self.layers.len() + 1 {
            return Err(integrity("/layers"));
        }
        let members =
            std::iter::once(&self.files).chain(self.layers.iter().map(|layer| &layer.files));
        let mut budget = self.target.max_bytes;
        let mut count = self.target.max_files;
        for (index, ((layer, files), zip)) in self.packs().zip(members).zip(zips).enumerate() {
            if layer.order as usize != index
                || (index > 0 && layer.required)
                || Artifact::new(zip) != layer.pack
                || delivery_hash(zip) != layer.sha1
            {
                return Err(integrity("/pack"));
            }
            count = count
                .checked_sub(files.len())
                .ok_or_else(|| integrity("/files"))?;
            budget = files
                .values()
                .try_fold(budget, |remaining, file| remaining.checked_sub(file.size))
                .ok_or_else(|| integrity("/files"))?;
            if !files.contains_key("pack.mcmeta") {
                return Err(integrity("/files"));
            }
            verify_members(zip, files, |_, _| {})?;
        }
        self.registries(registry).map(|_| ())
    }

    /// Load the authoritative items from the private registry of this trusted
    /// manifest. Recheck the frozen source, target, allocations and every patch
    /// without needing to reopen the already verified ZIPs on a server.
    pub fn item_registry(&self, registry: &[u8]) -> Result<ItemRegistry, Diagnostic> {
        self.registries(registry).map(|(items, _)| items)
    }

    /// Resolve active blocks and vanilla substitutions from a verified,
    /// world-specific build. Recheck all pool restrictions and reservations.
    pub fn block_registry(&self, registry: &[u8]) -> Result<BlockRegistry, Diagnostic> {
        self.registries(registry).map(|(_, blocks)| blocks)
    }

    /// Load the same measured fonts and HUD definitions used by Studio previews.
    pub fn hud_registry(&self, registry: &[u8]) -> Result<HudRegistry, Diagnostic> {
        self.load(registry).map(|(_, _, hud)| hud)
    }

    /// Load the matching gameplay registries together at a release boundary.
    pub fn registries(&self, registry: &[u8]) -> Result<(ItemRegistry, BlockRegistry), Diagnostic> {
        self.load(registry)
            .map(|(items, blocks, _)| (items, blocks))
    }

    fn load(
        &self,
        registry: &[u8],
    ) -> Result<(ItemRegistry, BlockRegistry, HudRegistry), Diagnostic> {
        if self.target != self.target.target.profile() {
            return Err(integrity("/target"));
        }
        if Artifact::new(registry) != self.registry {
            return Err(integrity("/registry"));
        }
        let data: Registry =
            serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
        if data.allocations != self.allocations
            || self.allocation_revision != BlobId::digest(&encode(&data.allocations)?)
        {
            return Err(integrity("/allocations"));
        }
        if data.rigs != self.rigs
            || data.glyph_advances != self.glyph_advances
            || data.shader_profiles != self.shader_profiles
            || !self.valid_shaders(&data.content)
            || data.target != self.target
            || !matches!(data.compiler_revision, 5..=COMPILER_REVISION)
            || data.schema_version != SCHEMA_VERSION
            || data.compiler_version != self.compiler_version
            || data.compiler_revision != self.compiler_revision
            || data.schema_version != self.schema_version
            || data.fallbacks != self.fallbacks
            || data.packs.into_iter().ne(self.packs())
            || data.target.target != data.allocations.target
            || self.source_revision != BlobId::digest(&encode(&data.content)?)
            || self.content_revisions != revisions(&data.content)?
        {
            return Err(integrity("/registry"));
        }
        layers::validate(
            &data.content,
            self.required,
            self.layers.iter().map(|layer| {
                (
                    layer.delivery.name.as_str(),
                    layer.delivery.dependencies.as_slice(),
                )
            }),
            &self.fallbacks,
        )?;
        if layers::fallbacks(&data.content, self.required, &self.fallbacks)? != self.fallbacks {
            return Err(integrity("/fallbacks"));
        }
        let items = compile_items(&data.content, &data.allocations, &self.fallbacks)?;
        if items
            .iter()
            .map(|entry| (&entry.id, &entry.item.material))
            .ne(&self.item_carriers)
        {
            return Err(integrity("/item_carriers"));
        }
        if items
            .iter()
            .map(|entry| (&entry.id, &entry.patch))
            .ne(&data.item_patches)
        {
            return Err(integrity("/registry/item_patches"));
        }
        for entry in items.iter() {
            let Some(item_model) = &entry.item_model else {
                continue;
            };
            let path = file(item_model.as_str(), "items", ".json");
            if !self.files.contains_key(&path) {
                return Err(integrity(&format!("/allocations/item_models/{}", entry.id)));
            }
        }
        let blocks = data.allocations.block_registry(&data.content)?;
        let hud = HudRegistry::compile(
            &data.content,
            &data.allocations.glyphs,
            &data.glyph_advances,
        )
        .map_err(|_| integrity("/registry/glyph_advances"))?;
        if !self.valid_fonts(&hud) {
            return Err(integrity("/files"));
        }
        Ok((items, blocks, hud))
    }
}

fn skin_limit() -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        code: DiagnosticCode::BedrockDifference,
        path: "/entries".into(),
        message: "NPC skins exceed the server registry limit. Bedrock will use the default look."
            .into(),
    }
}

/// Read the NPC textures of a verified private registry. Older and Java-only
/// releases have no local images. Each texture name binds the exact PNG.
pub fn release_npc_skins(registry: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, Diagnostic> {
    #[derive(Deserialize)]
    struct Images<'a> {
        #[serde(default, borrow)]
        npc_skins: BTreeMap<&'a str, &'a str>,
    }
    let invalid = || integrity("/registry/npc_skins");
    let images: Images<'_> = serde_json::from_slice(registry).map_err(|_| invalid())?;
    images
        .npc_skins
        .into_iter()
        .map(|(name, encoded)| {
            let png = hex::decode(encoded).map_err(|_| invalid())?;
            if name != format!("atoll:npc/{}", BlobId::digest(&png)) {
                return Err(invalid());
            }
            Ok((name.to_owned(), png))
        })
        .collect()
}

/// Load the gameplay registries from a release's private registry artifact
/// whose digest the caller already verified, such as a Kraken view artifact.
/// Checks the target and recompiles items and world blocks with the same
/// fallbacks and pool restrictions as [`PackManifest::registries`], without
/// the pack archive. Returns the target profile with both registries.
pub fn release_registries(
    registry: &[u8],
) -> Result<(TargetProfile, ItemRegistry, BlockRegistry), Diagnostic> {
    let data: Registry = serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
    if data.target != data.target.target.profile() || data.target.target != data.allocations.target
    {
        return Err(integrity("/target"));
    }
    let items = compile_items(&data.content, &data.allocations, &data.fallbacks)?;
    let blocks = data.allocations.block_registry(&data.content)?;
    Ok((data.target, items, blocks))
}

/// A kind of furniture and the displays that show it.
#[derive(Clone, Debug)]
pub struct FurnitureModel {
    /// Boxes, seats, rotation rule and the item that places it.
    pub shape: Furniture,
    /// Displays above the piece's origin.
    pub rig: RuntimeRig,
    /// Whether this is a Java model. Its one display is in the middle of the
    /// model, half a block above the origin, and not at its floor.
    pub java: bool,
}

/// Load the furniture from a release's private registry artifact whose digest
/// the caller already verified, such as a Kraken view artifact. A kind whose
/// model the pack does not have is left out.
pub fn release_furniture(
    registry: &[u8],
) -> Result<BTreeMap<ContentId, FurnitureModel>, Diagnostic> {
    let mut data: Registry =
        serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
    if data.target != data.target.target.profile() || data.target.target != data.allocations.target
    {
        return Err(integrity("/target"));
    }
    let mut kinds = BTreeMap::new();
    for entry in data.content.entries {
        let Definition::Furniture(shape) = entry.definition else {
            continue;
        };
        let (rig, java) = if let Some(rig) = data.rigs.remove(&entry.id) {
            (rig, false)
        } else if let Some(item_model) = data.allocations.item_models.remove(&entry.id) {
            let node = RigNode {
                id: "model".into(),
                parent: None,
                pivot: [0., 8., 0.],
                rotation: [0.; 3],
                display: Some(RuntimeDisplay {
                    item_model,
                    scale: 1.,
                    compensation: 1.,
                }),
            };
            (RuntimeRig { nodes: vec![node] }, true)
        } else {
            continue;
        };
        kinds.insert(entry.id, FurnitureModel { shape, rig, java });
    }
    Ok(kinds)
}

/// Load the measured fonts and HUD definitions from a release's private
/// registry artifact whose digest the caller already verified, such as a
/// Kraken view artifact. Checks the target and recompiles the same
/// [`HudRegistry`] as [`PackManifest::hud_registry`], without the archive.
pub fn release_hud_registry(registry: &[u8]) -> Result<HudRegistry, Diagnostic> {
    let data: Registry = serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
    if data.target != data.target.target.profile() || data.target.target != data.allocations.target
    {
        return Err(integrity("/target"));
    }
    HudRegistry::compile(
        &data.content,
        &data.allocations.glyphs,
        &data.glyph_advances,
    )
    .map_err(|_| integrity("/registry/glyph_advances"))
}

/// Load the rigs, mobs and scenes from a release's private registry artifact whose
/// digest the caller already verified. Checks the target and that every mob's
/// rig, bones and clips are present.
pub fn release_mobs(registry: &[u8]) -> Result<ReleaseMobs, Diagnostic> {
    let mut data: Registry =
        serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
    if data.target != data.target.target.profile() || data.target.target != data.allocations.target
    {
        return Err(integrity("/target"));
    }
    let mut release = ReleaseMobs::default();
    for entry in data.content.entries {
        if data.content.retired.contains(&entry.id) {
            continue;
        }
        match entry.definition {
            Definition::Rig(_) => {
                let graph = data
                    .rigs
                    .remove(&entry.id)
                    .ok_or_else(|| integrity("/registry/rigs"))?;
                // A registry of an earlier compiler has none. That only
                // matters to a mob that names a bone or a clip.
                let motion = data.motions.remove(&entry.id).unwrap_or_default();
                release.rigs.insert(entry.id, ReleaseRig { graph, motion });
            }
            Definition::Mob(mob) => {
                release.mobs.insert(entry.id, (entry.key, mob));
            }
            Definition::Scene(scene) => {
                release.scenes.insert(entry.id, (entry.key, scene));
            }
            _ => {}
        }
    }
    let complete = release.mobs.values().all(|(_, mob)| {
        release.rigs.get(&mob.model).is_some_and(|rig| {
            let bones = mob
                .hitboxes
                .iter()
                .filter_map(|hitbox| hitbox.bone.as_ref());
            let clip = |name: &str| rig.motion.clips.iter().any(|clip| clip.name == name);
            bones
                .into_iter()
                .all(|name| rig.motion.bones.contains_key(name))
                && mob.animations.named().all(|(_, name)| clip(name))
        })
    });
    if !complete {
        return Err(integrity("/registry/motions"));
    }
    Ok(release)
}

/// Load the sounds and emitters from a release's private registry artifact
/// whose digest the caller already verified, such as a Kraken view artifact.
/// Checks the target and uses the lengths measured when the pack was built.
///
/// `None` means that the pack was built before lengths were measured. Such a
/// release has no placed sounds, so nothing it promises is missing.
pub fn release_sound_registry(registry: &[u8]) -> Result<Option<SoundRegistry>, Diagnostic> {
    let data: Registry = serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
    if data.target != data.target.target.profile() || data.target.target != data.allocations.target
    {
        return Err(integrity("/target"));
    }
    let placed = data
        .content
        .entries
        .iter()
        .any(|entry| matches!(entry.definition, Definition::SoundEmitter(_)));
    match SoundRegistry::compile(&data.content, &data.recordings) {
        Ok(sounds) => Ok(Some(sounds)),
        Err(SoundError::Recording) if data.recordings.is_empty() && !placed => Ok(None),
        Err(error) => Err(Diagnostic::error(
            DiagnosticCode::Integrity,
            "/registry/recordings",
            error.to_string(),
        )),
    }
}

pub(super) fn verify_members(
    zip: &[u8],
    files: &BTreeMap<String, Artifact>,
    mut accept: impl FnMut(&str, &mut Vec<u8>),
) -> Result<(), Diagnostic> {
    let invalid = |_| integrity("/files");
    let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(invalid)?;
    if archive.len() != files.len() {
        return Err(integrity("/files"));
    }
    let mut bytes = Vec::new();
    for (index, (name, expected)) in files.iter().enumerate() {
        let file = archive.by_index(index).map_err(invalid)?;
        if file.name_raw() != name.as_bytes() || file.size() != expected.size {
            return Err(integrity("/files"));
        }
        bytes.clear();
        file.take(expected.size.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| integrity("/files"))?;
        if Artifact::new(&bytes) != *expected {
            return Err(integrity("/files"));
        }
        accept(name, &mut bytes);
    }
    Ok(())
}
