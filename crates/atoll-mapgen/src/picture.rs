//! An offline camera. Keep the client and decoded meshes out of the store,
//! including when the source is a locally saved revision.
mod raster;
pub(crate) use raster::Cards;

use crate::{Error, RenderConfig, Result, TileId, mesh, render, resources::Resources};
use atoll_store::{BlobId, Storage, Store};
use atoll_world::{
    MapStore, Placement,
    chunk::{Chunk, ChunkKind},
};
use raster::{Bounds, Frame};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

/// Minecraft angles in degrees. South is yaw zero and down is pitch 90.
#[derive(Clone, Copy, Debug)]
pub enum PictureCamera {
    /// Fit the occupied extent, looking in from above the southeast corner.
    Corner,
    /// Use the given eye position without moving it out of solid blocks.
    Position {
        /// Absolute block coordinates, including eye height.
        eye: [f64; 3],
        /// Horizontal angle, in degrees.
        yaw: f32,
        /// Vertical angle, in degrees.
        pitch: f32,
    },
}

/// A private, perspective PNG. The camera has no effect on a published preview.
#[derive(Clone, Debug)]
pub struct Picture {
    /// Output width in pixels.
    pub width: u32,
    /// Output height in pixels.
    pub height: u32,
    /// Attenuate daylight independently of block light.
    pub night: bool,
    /// Vertical field of view, in degrees.
    pub fov: f32,
    /// Namespaced dimension to draw.
    pub dimension: String,
    /// Where to look from.
    pub camera: PictureCamera,
}

impl Picture {
    fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > 4096
            || self.height > 4096
            || self.width * self.height > 4_194_304
        {
            return Err(Error::Camera(
                "choose 1 to 4,096 pixels per side and at most 4,194,304 pixels",
            ));
        }
        if !(10.0..=120.0).contains(&self.fov) {
            return Err(Error::Camera(
                "choose a vertical field of view from 10 to 120 degrees",
            ));
        }
        if let PictureCamera::Position { eye, yaw, pitch } = self.camera
            && (!eye.iter().all(|n| n.abs() <= 1_100_000_000.)
                || !yaw.is_finite()
                || !(-90.0..=90.0).contains(&pitch))
        {
            return Err(Error::Camera(
                "check the eye position and angles. Pitch must be between -90 and 90 degrees",
            ));
        }
        Ok(())
    }
}

fn check_time(start: Instant) -> Result<()> {
    if start.elapsed() > Duration::from_secs(300) {
        return Err(Error::Budget);
    }
    Ok(())
}

// The saved chunk rectangle often includes empty padding. Use actual blocks
// for the automatic camera, including tiny structures at large coordinates.
fn extend(bounds: &mut Bounds, chunk: Chunk) {
    let Chunk::Present(data) = chunk else { return };
    let [cx, cz] = data.position;
    for (section, layer) in data.sections {
        let Some(blocks) = layer.blocks else { continue };
        if !(-65_536..=65_535).contains(&section) {
            continue;
        }
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    if blocks.get(x, y, z).is_some_and(|s| !mesh::air(s)) {
                        bounds.add([
                            f64::from(cx * 16 + i32::from(x)),
                            f64::from(section * 16 + i32::from(y)),
                            f64::from(cz * 16 + i32::from(z)),
                        ]);
                    }
                }
            }
        }
    }
}

/// A private image and bounded warnings about the source geometry.
pub struct PictureResult {
    /// Full-size RGB8 PNG.
    pub png: Vec<u8>,
    /// Distinct warnings, including missing assets and tile budget fallbacks.
    pub warnings: BTreeSet<String>,
}

/// Render a saved dimension on the CPU with no window, network host or GPU.
/// The synchronous camera is limited to 1,024 detail tiles and five minutes,
/// checked between tiles and during rasterization. No files are extracted.
pub fn picture(
    store: &Store,
    revision: BlobId,
    config: &RenderConfig,
    options: &Picture,
) -> Result<PictureResult> {
    options.validate()?;
    let start = Instant::now();
    let maps = MapStore::new(store.clone());
    let manifest = maps.manifest(revision)?;
    render::budget(config, &manifest)?;
    // The sample buffer replaces the work plan, wire encoder and surface pyramid.
    if config.memory_bytes < (344 << 20) + config.max_quads * 224 {
        return Err(Error::Budget);
    }
    let mut bounds = Bounds::default();
    let mut tiles: BTreeMap<TileId, BTreeMap<String, Placement>> = BTreeMap::new();
    for pos in render::inventory(&maps, &manifest)?
        .into_keys()
        .filter(|p| p.dimension == options.dimension)
    {
        check_time(start)?;
        if matches!(options.camera, PictureCamera::Corner) {
            extend(
                &mut bounds,
                maps.chunk(revision, &pos.dimension, ChunkKind::Terrain, pos.x, pos.z)?,
            );
        }
        tiles
            .entry(TileId {
                dimension: pos.dimension,
                level: 0,
                x: pos.x.div_euclid(2),
                z: pos.z.div_euclid(2),
            })
            .or_default();
        if tiles.len() > 1024 {
            return Err(Error::Budget);
        }
    }
    for (id, p) in maps.metadata(revision)?.placements {
        if p.position.dimension == options.dimension {
            if !p.position.xyz.iter().all(|n| n.abs() <= 1_000_000_000.) {
                return Err(Error::Budget);
            }
            bounds.add(p.position.xyz);
            let group = tiles.entry(render::anchor(&p)).or_default();
            if group.len() >= 2048 {
                return Err(Error::Budget);
            }
            group.insert(id, p);
        }
    }
    if tiles.is_empty() {
        return Err(Error::Camera(
            "no saved terrain or displays in this dimension",
        ));
    }
    if tiles.len() > 1024 {
        return Err(Error::Budget);
    }
    let mut resources = {
        let read = |id: Option<BlobId>, mib: u64| {
            id.map(|id| store.blobs().clone().with_max_bytes(mib << 20).get(id))
                .transpose()
        };
        let client = config.vanilla.load(store)?;
        let pack = read(manifest.dependencies.pack, 96)?;
        let registry = read(manifest.dependencies.registry, 8)?;
        Resources::new(client.as_deref(), pack.as_deref(), registry.as_deref())?
    };
    let mut frame = Frame::new(options, bounds, start)?;
    let mut tiles: Vec<_> = tiles.into_iter().collect();
    // Front to back avoids shading occluded rooms.
    tiles.sort_by_key(|(tile, _)| frame.distance(tile));
    let mut warnings = BTreeSet::new();
    for (tile, placements) in tiles {
        check_time(start)?;
        let product = mesh::build(
            &maps,
            revision,
            &tile,
            &mut resources,
            placements,
            config.max_quads,
        )?;
        for message in product.messages {
            if warnings.len() == 64 {
                break;
            }
            warnings.insert(message);
        }
        frame.draw(&product.detail, &mut resources)?;
    }
    drop(resources);
    Ok(PictureResult {
        png: frame.png()?,
        warnings,
    })
}
