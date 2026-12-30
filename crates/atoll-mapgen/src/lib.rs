//! Replaceable previews of immutable map revisions, independent of the engine.
//!
//! Use [render_step] on a blocking worker, keeping only its returned object ID
//! in the job checkpoint. [render] is a synchronous convenience for local tools.
//! See `docs/architecture/map-tiles.md` for the streaming contract.

mod mesh;
mod picture;
mod render;
mod resources;
mod surface;
mod vanilla;
pub mod wire;

use atoll_store::BlobId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use picture::{Picture, PictureCamera, PictureResult, picture};
pub use render::{render, render_step};
pub use vanilla::{VanillaError, VanillaSource};

/// Bump whenever a resolver, downsampler or meshing rule changes.
pub const RENDERER_VERSION: u32 = 4;

/// Server-side configuration. Never deserialize this from a remote render request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RenderConfig {
    /// Local vanilla source. Disabled by default.
    pub vanilla: VanillaSource,
    /// Admission ceiling in bytes, including resources, scratch space and geometry.
    pub memory_bytes: usize,
    /// Number of surface levels, starting at 256 blocks per side.
    pub levels: u8,
    /// Per-detail-tile cap, including diagnostic geometry.
    pub max_quads: usize,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            vanilla: VanillaSource::default(),
            memory_bytes: 512 << 20,
            levels: 3,
            max_quads: 250_000,
        }
    }
}

/// Rendering failures. Domain reports contain recoverable asset and coverage issues.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Camera settings outside the supported range.
    #[error("invalid camera: {0}")]
    Camera(&'static str),
    /// Rendering would exceed an allocation or workload limit.
    #[error("render budget exceeded")]
    Budget,
    /// A named resource container is invalid.
    #[error("invalid rendering resource: {0}")]
    Resource(&'static str),
    /// Malformed, truncated or unsupported tile.
    #[error("invalid tile data")]
    Format,
    /// Failed to obtain the configured vanilla source.
    #[error(transparent)]
    Vanilla(#[from] VanillaError),
    /// An authoritative revision object could not be opened.
    #[error(transparent)]
    World(#[from] atoll_world::WorldError),
    /// Failed to load or write an immutable object.
    #[error(transparent)]
    Blob(#[from] atoll_store::BlobError),
    /// Cache index failure.
    #[error(transparent)]
    Store(#[from] atoll_store::Error),
    /// A staging or report document could not be encoded or read.
    #[error("invalid render document")]
    Json(#[from] serde_json::Error),
}

type Result<T> = std::result::Result<T, Error>;

/// Tile coordinates are signed grid indices, never block positions.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct TileId {
    /// Zero for detail, one for one sample per block, then twice the span.
    pub level: u8,
    /// Namespaced dimension of the source.
    pub dimension: String,
    /// East-positive grid coordinate.
    pub x: i32,
    /// South-positive grid coordinate.
    pub z: i32,
}

impl TileId {
    fn parent(&self) -> Self {
        let factor = if self.level == 0 { 8 } else { 2 };
        Self {
            level: self.level + 1,
            dimension: self.dimension.clone(),
            x: self.x.div_euclid(factor),
            z: self.z.div_euclid(factor),
        }
    }
}

/// Non-exclusive counts of core columns touching each kind of coverage.
/// Mixed coarse columns contribute to more than one count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Coverage {
    /// Some visible terrain or display.
    pub occupied: u32,
    /// Saved but empty space.
    pub empty: u32,
    /// Unwritten or ungenerated space.
    pub absent: u32,
    /// Damaged chunk data.
    pub corrupt: u32,
    /// No available decoder.
    pub unsupported: u32,
}

/// One immutable lookup. The key addresses inputs, the blob verifies the bytes.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TileRef {
    /// Spatial lookup.
    pub tile: TileId,
    /// Renderer, settings and effective dependencies.
    #[schemars(with = "String")]
    pub key: BlobId,
    /// Exact byte digest.
    #[schemars(with = "String")]
    pub blob: BlobId,
    /// Core coverage without the shared border.
    pub coverage: Coverage,
    /// Encoded transfer size.
    pub bytes: u64,
}

/// A recoverable, bounded preview finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Diagnostic {
    /// None for revision-wide findings.
    pub tile: Option<TileId>,
    /// Reason and affected asset or chunk, where applicable.
    pub message: String,
}

/// Terrain changed since the first parent, including removals and stored air.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct ChangedChunk {
    /// Namespaced dimension.
    pub dimension: String,
    /// Absolute chunk X.
    pub x: i32,
    /// Absolute chunk Z.
    pub z: i32,
}

/// Headless camera presets for a map card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThumbnailPreset {
    /// North-up orthographic projection.
    #[default]
    Overhead,
    /// Oblique projection of the lit height field.
    Isometric,
}

/// Immutable preview manifest published after all work is complete.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RenderReport {
    /// Source manifest.
    #[schemars(with = "String")]
    pub revision: BlobId,
    /// Version used in dependency keys.
    pub renderer: u32,
    /// Sorted by level, dimension and grid coordinates. Omitted areas are absent.
    pub tiles: Vec<TileRef>,
    /// Bounded findings for this preview.
    pub diagnostics: Vec<Diagnostic>,
    /// Content address of the overhead PNG.
    #[schemars(with = "String")]
    pub thumbnail: BlobId,
    /// Isometric PNG. Old reports have only the overhead preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub isometric: Option<BlobId>,
    /// Private atlas of client sprites used in this report. Absent for
    /// palette previews and reports from before the installation switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub atlas: Option<BlobId>,
    /// Changes compared with the first parent, or all saved chunks on import.
    pub changed_chunks: Vec<ChangedChunk>,
}

impl RenderReport {
    /// Dependency identity includes the revision even when two revisions
    /// produce identical PNG bytes. Tile keys bind all sampled assets.
    pub fn thumbnail_key(&self, preset: ThumbnailPreset) -> Result<BlobId> {
        let keys: Vec<_> = self.tiles.iter().map(|tile| tile.key).collect();
        render::digest(&("thumbnail-v2", self.renderer, self.revision, keys, preset))
    }
}

/// Drawing order for detail primitives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Pass {
    /// Fully covered pixels.
    Opaque,
    /// Alpha-tested sprites.
    Cutout,
    /// Alpha-blended surfaces.
    Translucent,
}
