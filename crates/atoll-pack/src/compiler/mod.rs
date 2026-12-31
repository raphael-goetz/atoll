//! Compile one frozen content snapshot on a blocking worker, without publishing it.
//!
//! Use [`compile`] with an [`AssetSource`] (including [`BlobStore`]) and retain
//! the resulting [`PackManifest::allocations`] for the next build of that target.
//! An error never returns a partial pack. The registration data stays outside
//! the ZIP, so gameplay-only changes do not force a new client download.
//! To split sound files and their catalogs or add alternative texture sets,
//! supply [`CompileOptions::layers`] in stack order. [`CompiledPack::verify`]
//! checks the entire set, including its registry and vanilla fallbacks.
//! [PackManifest::hud_registry] loads measured glyphs and localized HUDs.
//! Only optional [ShaderProfile] layers can enhance the shader-free base.
//!
//! Model dependencies use Java resource locations. For example, `demo:item/coin`
//! looks up `demo:textures/item/coin.png` in [`ContentSet::assets`]. The folder
//! prefix and extension are optional. Bind animation metadata next to the PNG
//! as `demo:textures/item/coin.png.mcmeta`. Unbound Minecraft resources are
//! provided by the client. Supply overlays in explicit low-to-high order.
//!
//! For Blockbench rigs, explicit texture variables match the source texture
//! ID (the decimal slot by default) and override embedded PNGs. Relative
//! links resolve in the model's namespace using the snapshot asset map.
//! Read [`PackManifest::rigs`] for the active display graphs of rigs and
//! furniture. The same graphs are stored in the registry under `rigs`.
//! Generate their schema with
//! `schemars::schema_for!(BTreeMap<atoll_content::ContentId, atoll_model::RuntimeRig>)`.
//!
//! ```
//! use atoll_content::ContentSet;
//! use atoll_pack::compiler::{AssetSource, CompileOptions, PackManifest, Target, compile};
//!
//! fn build(set: &ContentSet, blobs: &dyn AssetSource, last: Option<&PackManifest>)
//!     -> Result<PackManifest, Box<dyn std::error::Error>>
//! {
//!     let mut options = CompileOptions::new(Target::Java26_4_1);
//!     options.previous = last.map(|manifest| &manifest.allocations);
//!     let pack = compile(set, blobs, options)?;
//!     pack.verify()?;
//!     // Stage the verified ZIPs and registry before publishing the manifest.
//!     Ok(pack.manifest)
//! }
//! ```

mod allocation;
mod archive;
pub mod bedrock;
mod carriers;
mod fonts;
mod layers;
mod models;
mod overlay;
mod render;
mod rigs;

use std::collections::{BTreeMap, HashMap};

use atoll_content::{CarrierPools, ContentSet, Key, Severity};
use atoll_model::BakeProfile;
use atoll_store::{BlobError, BlobId, BlobStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use allocation::Allocations;
pub use archive::{
    Artifact, CompiledPack, FurnitureModel, LayerManifest, PackLayer, PackManifest, ReleaseMobs,
    ReleaseRig, RigMotion, release_furniture, release_hud_registry, release_mobs,
    release_npc_skins, release_registries, release_sound_registry,
};
pub use carriers::carrier_state;
pub use layers::{LayerAssets, OptionalLayer, ShaderProfile, VanillaFallback};
pub use overlay::{ConflictPolicy, Overlay};

/// Supported compiler targets. This enum does not affect protocol negotiation.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
pub enum Target {
    /// Pinned Java release.
    #[serde(rename = "java-26.4.1")]
    Java26_4_1,
    /// Compile-only compatibility fixture.
    #[serde(rename = "java-1.21.4")]
    Java1_21_4,
}

/// Client capabilities and compiler budgets frozen into the manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TargetProfile {
    /// Stable profile identifier.
    pub target: Target,
    /// Resource pack major version.
    pub pack_format: u32,
    /// Resource pack minor version.
    pub minor: u32,
    /// Coordinate and rotation rules used for Blockbench geometry.
    pub bake: BakeProfile,
    /// Namespaced item definitions in the items directory.
    pub item_definitions: bool,
    /// Direct selection using the item_model component.
    pub item_model_component: bool,
    /// Bitmap and signed space providers.
    pub font_providers: bool,
    /// One sounds.json per namespace.
    pub namespaced_sounds: bool,
    /// Block state variants keyed by a full selector.
    pub block_variants: bool,
    /// Separate sprite atlas for items.
    pub separate_item_atlas: bool,
    /// Support for saddle equipment slots.
    pub saddle_slot: bool,
    /// Maximum total uncompressed bytes, also used to bound imported overlays.
    pub max_bytes: u64,
    /// Maximum number of entries across the complete stack.
    pub max_files: usize,
    /// Maximum number of model dependencies along one path.
    pub max_model_depth: usize,
    /// Inclusive private-use code point range per font.
    pub glyph_range: [char; 2],
}

impl Target {
    /// Format 104.0 follows the pin in Pumpkin-MC/Pumpkin/assets/game_version.json.
    /// The format 46 fixture is specified by ADR-0003.
    pub fn profile(self) -> TargetProfile {
        let current = self == Self::Java26_4_1;
        TargetProfile {
            target: self,
            pack_format: if current { 104 } else { 46 },
            minor: 0,
            bake: match self {
                Self::Java26_4_1 => BakeProfile::Java26_4_1,
                Self::Java1_21_4 => BakeProfile::Java1_21_4,
            },
            item_definitions: true,
            item_model_component: true,
            font_providers: true,
            namespaced_sounds: true,
            block_variants: true,
            separate_item_atlas: current,
            saddle_slot: current,
            max_bytes: 256 * 1024 * 1024,
            max_files: 65_534,
            max_model_depth: 64,
            glyph_range: ['\u{e000}', '\u{f8ff}'],
        }
    }

    /// Safe slots before any additional world-specific reservations.
    pub fn carrier_pools(self) -> CarrierPools {
        carriers::pools(self.profile().pack_format)
    }
}

/// Additional inputs to a snapshot build.
pub struct CompileOptions<'a> {
    /// Explicit pack target.
    pub target: Target,
    /// World that owns this build's block reservations. Defaults to the overworld.
    pub world: Option<&'a Key>,
    /// Last successful allocations for this world and target.
    pub previous: Option<&'a Allocations>,
    /// Subset of target pools allowed by this world. Omission retains a previous
    /// restriction, or selects the target defaults on the first build.
    pub pools: Option<&'a CarrierPools>,
    /// In-memory base packs, in precedence order.
    pub overlays: &'a [Overlay],
    /// Require successful application of the base pack before activation.
    pub required: bool,
    /// Optional packs, in low-to-high priority order after the base.
    pub layers: &'a [OptionalLayer],
    /// Vanilla presentation for content associated with optional packs.
    pub fallbacks: &'a [VanillaFallback],
    /// Whether unsupported optional item components should block the build.
    pub unsupported: Severity,
}

impl CompileOptions<'_> {
    /// A strict first build, without additional reservations or overlays.
    pub fn new(target: Target) -> Self {
        Self {
            target,
            world: None,
            previous: None,
            pools: None,
            overlays: &[],
            required: true,
            layers: &[],
            fallbacks: &[],
            unsupported: Severity::Error,
        }
    }
}

/// Read-only access to the snapshot's content-addressed blobs.
pub trait AssetSource {
    /// Return `None` if an address is absent. The compiler checks every digest.
    fn read(&self, id: BlobId) -> Result<Option<Vec<u8>>, BlobError>;
}

impl AssetSource for BlobStore {
    fn read(&self, id: BlobId) -> Result<Option<Vec<u8>>, BlobError> {
        match self.get(id) {
            Err(BlobError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        }
    }
}

impl AssetSource for HashMap<BlobId, Vec<u8>> {
    fn read(&self, id: BlobId) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(self.get(&id).cloned())
    }
}

/// Machine-readable reason for a build finding.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    /// Original content validation or carrier planning reason.
    Content(atoll_content::DiagnosticCode),
    /// A required sprite or bitmap was absent.
    MissingTexture,
    /// A target-specific geometry adjustment or preview warning.
    Bake(atoll_model::BakeCode),
    /// A source model, parent, or override was absent or cyclic.
    UnresolvedModel,
    /// A required audio file or metadata sidecar was absent.
    MissingAsset,
    /// A blob failed validation or digest verification.
    InvalidAsset,
    /// The backing store could not read a blob.
    Storage,
    /// Target cannot express the requested feature.
    UnsupportedFeature,
    /// A non-blocking difference specific to the Bedrock companion.
    BedrockDifference,
    /// Invalid or conflicting retained assignment.
    AllocationConflict,
    /// No more free glyphs.
    GlyphExhausted,
    /// Different generated resources resolve to the same path.
    OutputConflict,
    /// An overlay collides with existing content.
    OverlayConflict,
    /// Unsafe path or invalid imported data.
    InvalidOverlay,
    /// Invalid pack ordering, asset selection or vanilla representation.
    InvalidLayer,
    /// An output exceeds a profile limit.
    LimitExceeded,
    /// Encoding or archive I/O failed.
    Packaging,
    /// Artifact bytes or registry mappings disagree with the manifest.
    Integrity,
}

/// A finding with an RFC 6901 pointer into content or build inputs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{path}: {message}")]
pub struct Diagnostic {
    /// Whether this blocks publication.
    pub severity: Severity,
    /// Stable classification.
    pub code: DiagnosticCode,
    /// Source location, including the original entry index.
    pub path: String,
    /// Explanation safe to return to editors.
    pub message: String,
}

impl Diagnostic {
    fn error(code: DiagnosticCode, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            code,
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Build failure. Content validation may report multiple independent problems.
#[derive(Debug, thiserror::Error)]
#[error("pack compilation failed with {} diagnostic(s)", .diagnostics.len())]
pub struct CompileError {
    /// Findings blocking this snapshot.
    pub diagnostics: Vec<Diagnostic>,
}

impl From<Diagnostic> for CompileError {
    fn from(error: Diagnostic) -> Self {
        Self {
            diagnostics: vec![error],
        }
    }
}

fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn canonical_json(value: &Value) -> Result<Vec<u8>, Diagnostic> {
    // Explicit sorting also works if a workspace consumer enables preserve_order.
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    serde_json::to_vec(&sorted).map_err(archive::packaging)
}

type Files = BTreeMap<String, Vec<u8>>;

/// Validate, plan, lower and package a complete snapshot. All times, paths,
/// permissions and compression parameters are independent of the local machine.
pub fn compile(
    content: &ContentSet,
    blobs: &dyn AssetSource,
    options: CompileOptions<'_>,
) -> Result<CompiledPack, CompileError> {
    compile_targets(content, blobs, options, None)
}

/// Build both editions in one pass over the same validated snapshot.
/// Pass the last [PackManifest::bedrock_allocations] on subsequent builds.
/// A Bedrock-only capacity limit leaves the Java edition available, with a
/// warning and no Bedrock ZIP. Integrity and storage failures abort the build.
pub fn compile_release(
    content: &ContentSet,
    blobs: &dyn AssetSource,
    options: CompileOptions<'_>,
    previous: &bedrock::BedrockAllocations,
) -> Result<CompiledPack, CompileError> {
    compile_targets(content, blobs, options, Some(previous))
}

fn compile_targets(
    content: &ContentSet,
    blobs: &dyn AssetSource,
    options: CompileOptions<'_>,
    previous: Option<&bedrock::BedrockAllocations>,
) -> Result<CompiledPack, CompileError> {
    let profile = options.target.profile();
    let mut warnings = Vec::new();
    let selected = layers::select(options.layers, options.target, &mut warnings)?;
    layers::validate(
        content,
        options.required,
        selected
            .iter()
            .map(|layer| (layer.name.as_str(), layer.dependencies.as_slice())),
        options.fallbacks,
    )?;
    let plan = allocation::plan(content, &options, &profile)?;
    warnings.extend(allocation::capabilities(
        content,
        &profile,
        options.unsupported,
    )?);
    let mut output = render::Renderer::new(content, blobs, &profile, plan);
    output.generate()?;
    let clips = output
        .motions
        .iter()
        .map(|(&rig, motion)| {
            let names = motion.clips.iter().map(|clip| clip.name.clone());
            (rig, names.collect())
        })
        .collect();
    let mut unknown = content.check_hitbox_bones(&output.bones);
    unknown.extend(content.check_mob_clips(&clips));
    unknown.extend(content.check_scene_clips(&clips));
    if !unknown.is_empty() {
        return Err(CompileError {
            diagnostics: unknown
                .into_iter()
                .map(|d| Diagnostic {
                    severity: d.severity,
                    code: DiagnosticCode::Content(d.code),
                    path: d.path,
                    message: d.message,
                })
                .collect(),
        });
    }
    output.merge(options.overlays)?;
    warnings.append(&mut output.warnings);
    let companion = previous.map(|last| (last, bedrock::generate(&output, last)));
    let with_skins = companion.as_ref().is_some_and(|(_, result)| result.is_ok());
    let mut pack = archive::package(output, &options, &selected, warnings, with_skins)?;
    if let Some((last, result)) = companion {
        match result.and_then(|(builder, allocations)| {
            builder.finish(allocations, pack.manifest.source_revision)
        }) {
            Ok((resources, meta)) => {
                pack.warnings.extend(meta.diagnostics(content));
                pack.bedrock = Some(resources);
                pack.manifest.bedrock = Some(meta);
            }
            Err(mut warning)
                if matches!(
                    warning.code,
                    DiagnosticCode::GlyphExhausted | DiagnosticCode::LimitExceeded
                ) =>
            {
                warning.severity = Severity::Warning;
                warning.message = format!(
                    "{}, so this release has no Bedrock pack.",
                    warning.message.trim_end_matches('.')
                );
                pack.warnings.push(warning.clone());
                pack.manifest.bedrock_omission = Some(bedrock::BedrockOmission {
                    allocations: last.clone(),
                    warning,
                });
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(pack)
}
