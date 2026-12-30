//! IO-free import of Blockbench projects and Java model JSON, item baking and
//! [rig playback](rig) for the server and Studio.
//!
//! The IR uses Blockbench 5 axes (+X east, +Y up, +Z south), XYZ components,
//! Euler angles in degrees and 16 model units per block. Pivots are offsets
//! from the parent pivot in the unposed model. For a rest pose, translate by
//! that offset, then apply the local rotation. Cube coordinates and locators
//! are relative to the owning pivot. Animation offsets use the same axes,
//! including when the project was saved before Blockbench 5.
//!
//! The importer preserves source order for tables and siblings. Map keys have
//! a stable order and unrelated editor state is discarded. For a deterministic
//! resolver, `serde_json::to_vec(&import.model)` gives reproducible IR bytes.
//! Use `schemars::schema_for!(atoll_model::Model)` for the IR schema.
//!
//! ```
//! use atoll_model::{TextureSource, import_bbmodel};
//! # fn example(bytes: &[u8]) -> Result<(), atoll_model::ImportError> {
//! let import = import_bbmodel(bytes, |source| match source {
//!     TextureSource::Embedded(png) => blake3::hash(png).to_hex().as_str().parse().ok(),
//!     TextureSource::Path(_) => None, // No external assets in this example.
//! })?;
//! for finding in &import.report.diagnostics {
//!     // Present the source pointer and compatibility code in the editor.
//!     let _ = (&finding.path, finding.code);
//! }
//! # Ok(())
//! # }
//! ```

pub mod animation;
mod bake;
pub mod bedrock;
mod geometry;
mod hierarchy;
mod input;
mod java;
mod report;
pub mod rig;
pub mod scene;
mod texture;

pub use animation::{
    AnimationClip, BezierHandles, BoneAnimator, Interpolation, Keyframe, LoopMode,
};
pub use atoll_content::AssetHash;
pub use bake::*;
pub use geometry::*;
pub use hierarchy::Bone;
use input::{array, pointer_token, read};
pub use java::{JavaModelError, import_java_model};
pub use report::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
pub use texture::{Texture, TextureSource};

/// Project information that affects import or interpretation of the source.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Meta {
    /// Original project format version, including any patch component.
    pub format_version: String,
    /// Blockbench editing mode, for example `free`.
    pub model_format: Option<String>,
    /// Project default, overridden by an individual cube's `box_uv`.
    #[serde(default)]
    pub box_uv: bool,
}

impl Meta {
    fn version(&self) -> Result<(u32, u32), ImportError> {
        let invalid =
            || ImportError::invalid("/meta/format_version", "expected Blockbench 4.x or 5.x");
        let mut parts = self.format_version.split('.');
        let mut component = || {
            parts
                .next()
                .and_then(|part| part.parse::<u32>().ok())
                .ok_or_else(invalid)
        };
        let major = component()?;
        let minor = component()?;
        if !matches!(major, 4 | 5)
            || parts
                .next()
                .is_some_and(|patch| patch.parse::<u32>().is_err())
            || parts.next().is_some()
        {
            return Err(invalid());
        }
        Ok((major, minor))
    }
}

/// A UV grid or pixel size.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Resolution {
    /// Horizontal extent.
    #[schemars(range(min = 1))]
    pub width: u32,
    /// Vertical extent.
    #[schemars(range(min = 1))]
    pub height: u32,
}

/// A reusable rig, prior to Minecraft-specific model baking.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Model {
    /// Authored project name, if saved in the project.
    pub name: Option<String>,
    /// Source format and defaults.
    pub meta: Meta,
    /// Default UV grid. A texture may supply its own grid.
    pub resolution: Resolution,
    /// Flat, parent-first tree. A missing parent denotes a root.
    pub bones: Vec<Bone>,
    /// Stable source slots, including any unresolved assets.
    pub textures: Vec<Texture>,
    /// Named clips in source order.
    pub animations: Vec<AnimationClip>,
}

/// An imported rig and its source-specific compatibility findings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[must_use = "review compatibility findings before baking the model"]
pub struct ImportedModel {
    /// Target-independent representation, including geometry requiring a bake workaround.
    pub model: Model,
    /// Review before publishing, especially for unresolved assets.
    pub report: CompatibilityReport,
}

/// Budget used to flag expensive rigs. This does not truncate the model.
#[derive(Clone, Copy, Debug)]
pub struct ImportOptions {
    /// Warn once at the first bone beyond this count, including a loose geometry root.
    /// The default of 256 is an Atoll budget, independent of Minecraft's item rules.
    pub max_bones: usize,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { max_bones: 256 }
    }
}

/// Import with the default bone budget. See [`ImportOptions::import`].
pub fn import_bbmodel(
    bytes: &[u8],
    resolver: impl FnMut(TextureSource<'_>) -> Option<AssetHash>,
) -> Result<ImportedModel, ImportError> {
    ImportOptions::default().import(bytes, resolver)
}

impl ImportOptions {
    /// Parse a UTF-8 project with at most 16 MiB, 250,000 JSON values, 96
    /// levels of JSON nesting and 40 levels of bone hierarchy. Reject duplicate
    /// keys, ambiguous references, unsupported geometry and nonnumeric motion.
    ///
    /// The caller resolves original PNG bytes or safe relative asset keys to
    /// verified BLAKE3 addresses. Return `None` if unavailable. The resolver may
    /// run before a later texture fails validation, so stage any writes until
    /// the complete import succeeds.
    pub fn import(
        &self,
        bytes: &[u8],
        mut resolver: impl FnMut(TextureSource<'_>) -> Option<AssetHash>,
    ) -> Result<ImportedModel, ImportError> {
        let project = input::parse(bytes)?;
        let name = read(&project["name"], "/name")?;
        let meta: Meta = read(&project["meta"], "/meta")?;
        let version = meta.version()?;
        let resolution: Resolution = read(&project["resolution"], "/resolution")?;
        if resolution.width == 0 || resolution.height == 0 {
            return Err(ImportError::invalid(
                "/resolution",
                "expected positive UV dimensions",
            ));
        }
        let mut report = CompatibilityReport::default();
        let textures = array(&project, "textures", "")?;
        let bones = hierarchy::parse(
            &project,
            meta.box_uv,
            meta.box_uv && version < (4, 5),
            textures.len(),
            self.max_bones,
            &mut report,
        )?;
        let ids = bones.iter().filter_map(|bone| bone.uuid.clone()).collect();
        let animations =
            animation::parse(array(&project, "animations", "")?, &ids, version.0 == 4)?;
        let textures = texture::parse(textures, resolution, &mut resolver, &mut report)?;
        Ok(ImportedModel {
            model: Model {
                name,
                meta,
                resolution,
                bones,
                textures,
                animations,
            },
            report,
        })
    }
}
