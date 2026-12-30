//! Validate untrusted resource bytes before publishing them to the blob store.
//!
//! The digest identifies the original file. A texture's intended use, animation
//! sidecar and a font's grid are supplied separately by the caller. Persist the
//! returned record with the content revision to retain that interpretation.
//!
//! ```
//! use atoll_pack::assets::{AssetPipeline, DeclaredKind, Limits};
//! use atoll_store::BlobStore;
//!
//! # fn example(blobs: &BlobStore) -> Result<(), Box<dyn std::error::Error>> {
//! let pipeline = AssetPipeline::new(blobs);
//! let bytes = br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/coin"}}"#;
//! let model = pipeline.ingest(bytes, DeclaredKind::Model, &Limits::default())?;
//! assert_eq!(blobs.get(model.hash)?, bytes);
//! # Ok(()) }
//! # let data = tempfile::tempdir()?;
//! # example(&BlobStore::open(data.path())?)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod animation;
pub(crate) mod image;
pub(crate) mod json;
pub(crate) mod model;
pub(crate) mod sound;

use atoll_store::{BlobError, BlobId, BlobStore};
use atoll_types::{ApiError, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use animation::{Animation, AnimationFrame};
pub use image::{ColorType, GlyphGrid, ImageMetadata, TexturePurpose};
pub use model::ModelMetadata;
pub use sound::SoundMetadata;

/// First failure, safe to return through Atoll operations without exposing
/// upload contents, parser internals or storage paths.
pub type Diagnostics = ApiError;

fn invalid(message: &'static str) -> Diagnostics {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn take<const N: usize>(data: &mut &[u8]) -> Option<[u8; N]> {
    data.split_off(..N)?.try_into().ok()
}

/// Inclusive limits applied before an asset can be stored.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Maximum encoded bytes in one upload, including any sidecar.
    pub max_bytes: usize,
    /// Maximum encoded bytes per JSON document, including a texture sidecar.
    pub max_json_bytes: usize,
    /// Maximum nested JSON containers, also subject to serde_json's recursion limit.
    pub max_json_depth: usize,
    /// Maximum JSON values, including arrays, objects and their descendants.
    pub max_json_nodes: usize,
    /// Maximum width or height in pixels of the complete PNG.
    pub max_dimension: u32,
    /// Pixel budget in bytes, accounting for at least an RGBA8 working image.
    pub max_decoded_bytes: usize,
    /// Maximum sprite cells and maximum entries in a playback sequence.
    pub max_frames: u32,
    /// Maximum channels in one Vorbis stream.
    pub max_channels: u8,
    /// Lowest accepted sample rate in Hz.
    pub min_sample_rate: u32,
    /// Highest accepted sample rate in Hz.
    pub max_sample_rate: u32,
    /// Maximum duration of one sound in milliseconds.
    pub max_duration_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 32 * 1024 * 1024,
            max_json_bytes: 4 * 1024 * 1024,
            max_json_depth: 64,
            max_json_nodes: 100_000,
            max_dimension: 8192,
            max_decoded_bytes: 64 * 1024 * 1024,
            max_frames: 1024,
            max_channels: 2,
            min_sample_rate: 8000,
            max_sample_rate: 96_000,
            max_duration_ms: 600_000,
        }
    }
}

/// Caller intent. Each variant still requires a matching, valid file.
#[derive(Clone, Copy, Debug)]
pub enum DeclaredKind<'a> {
    /// A PNG with optional Java texture metadata.
    Texture {
        /// Select the sprite dimension rules.
        purpose: TexturePurpose,
        /// Original bytes of the accompanying `.png.mcmeta`, if supplied.
        mcmeta: Option<&'a [u8]>,
    },
    /// A single PNG containing equal-sized glyphs.
    FontBitmap(GlyphGrid),
    /// One Ogg Vorbis logical stream with at most 1 MiB of comments.
    Sound,
    /// A vanilla block or item model.
    Model,
    /// A Blockbench project.
    Blockbench,
}

/// Format and use established by validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// PNG texture.
    Texture,
    /// Bitmap font sheet.
    FontBitmap,
    /// Ogg Vorbis sound.
    Sound,
    /// Vanilla block or item model.
    Model,
    /// Blockbench project.
    Blockbench,
    /// Structure for the build tools. No pack contains it, and the host
    /// validates it outside this pipeline.
    Schematic,
}

/// Format-specific facts derived from an upload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetMetadata {
    /// A texture and any validated playback instructions.
    Texture {
        /// Complete PNG, before slicing it into frames.
        image: ImageMetadata,
        /// Absent for static textures.
        animation: Option<Animation>,
    },
    /// A sheet of HUD glyphs.
    FontBitmap {
        /// Complete PNG.
        image: ImageMetadata,
        /// Validated layout within this bitmap.
        grid: GlyphGrid,
    },
    /// Sound stream properties.
    Sound(SoundMetadata),
    /// Texture dependencies of a vanilla model or a Blockbench project.
    Model(ModelMetadata),
    /// Extents of a schematic.
    Schematic {
        /// Blocks along X, Y and Z.
        size: [u16; 3],
        /// Java format version of its blocks and entities.
        data_version: i32,
    },
}

/// Deterministic result for a file and its declaration. No path or upload time
/// participates in the record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AssetRecord {
    /// BLAKE3 address of the original file in the blob store.
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
    pub hash: BlobId,
    /// Validated asset kind.
    pub kind: AssetKind,
    /// Original blob length in bytes, excluding any sidecar.
    pub size: u64,
    /// Information for subsequent dependency resolution and pack compilation.
    pub metadata: AssetMetadata,
}

/// Synchronous validator and publisher. Run on a blocking worker in async code.
pub struct AssetPipeline<'a> {
    blobs: &'a BlobStore,
}

impl<'a> AssetPipeline<'a> {
    /// Use the same blob store as the owning content repository.
    pub fn new(blobs: &'a BlobStore) -> Self {
        Self { blobs }
    }

    /// Check the entire upload before publishing its bytes. The caller owns
    /// committing the resulting reference and keeping it reachable during GC.
    pub fn ingest(
        &self,
        bytes: &[u8],
        declared_kind: DeclaredKind<'_>,
        limits: &Limits,
    ) -> Result<AssetRecord, Diagnostics> {
        let (kind, metadata) = Self::validate(bytes, declared_kind, limits)?;
        let hash = self.blobs.put(bytes).map_err(|error| match error {
            BlobError::TooLarge { .. } => invalid("asset exceeds the blob store byte limit"),
            _ => ApiError::new(ErrorCode::Unavailable, "asset storage failed"),
        })?;
        Ok(AssetRecord {
            hash,
            kind,
            size: bytes.len() as u64,
            metadata,
        })
    }

    /// Check the entire asset without publishing bytes during an installation plan.
    pub(crate) fn validate(
        bytes: &[u8],
        declared_kind: DeclaredKind<'_>,
        limits: &Limits,
    ) -> Result<(AssetKind, AssetMetadata), Diagnostics> {
        let sidecar_size = match declared_kind {
            DeclaredKind::Texture {
                mcmeta: Some(data), ..
            } => data.len(),
            _ => 0,
        };
        if bytes
            .len()
            .checked_add(sidecar_size)
            .is_none_or(|n| n > limits.max_bytes)
        {
            return Err(invalid("asset exceeds the upload byte limit"));
        }

        let mismatch = || invalid("asset format does not match the declared kind");
        let (kind, metadata) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            image::validate(bytes, declared_kind, limits)?
        } else if bytes.starts_with(b"OggS") {
            if !matches!(declared_kind, DeclaredKind::Sound) {
                return Err(mismatch());
            }
            (
                AssetKind::Sound,
                AssetMetadata::Sound(sound::validate(bytes, limits)?),
            )
        } else if bytes.trim_ascii_start().starts_with(b"{") {
            let value = json::parse(bytes, limits, limits.max_json_nodes)?;
            let (kind, model) = model::validate(&value)?;
            if !matches!(
                (declared_kind, kind),
                (DeclaredKind::Model, AssetKind::Model)
                    | (DeclaredKind::Blockbench, AssetKind::Blockbench)
            ) {
                return Err(mismatch());
            }
            if kind == AssetKind::Blockbench
                && value["textures"]
                    .as_array()
                    .is_some_and(|entries| entries.iter().any(model::embedded))
            {
                // Match the compiler's bounded validation before accepting a
                // project whose embedded pixels supersede local editor links.
                let _ = atoll_model::import_bbmodel(bytes, |_| None)
                    .map_err(|_| invalid("invalid Blockbench project or embedded PNG"))?;
            }
            (kind, AssetMetadata::Model(model))
        } else {
            return Err(invalid("unrecognized asset format"));
        };

        Ok((kind, metadata))
    }
}
