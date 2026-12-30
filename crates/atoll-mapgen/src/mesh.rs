//! Mesh three horizontal slices at a time with a one-block apron for face
//! shading. Never expand a sparse interval between distant sections.
mod shade;

use shade::Shade;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use atoll_store::BlobId;
use atoll_world::{
    MapStore, Placement,
    chunk::{BlockState, Chunk, ChunkData, ChunkKind, Section},
};

use crate::{
    Error, Pass, Result, TileId,
    resources::{self, Model, Quad, Resources, Texture, Tints},
    wire::{self, Detail, Face, Material, Sample, Vertex},
};

const STRIDE: usize = 34;
const COLUMNS: usize = 32 * 32;
const MAX_FINDINGS: usize = 64;

pub(crate) struct Product {
    pub detail: Detail,
    pub columns: Vec<Sample>,
    pub messages: BTreeSet<String>,
    pub dependencies: Vec<String>,
    pub border: String,
}

struct Builder {
    product: Product,
    atlas: Atlas,
    assets: HashSet<BlobId>,
    border: blake3::Hasher,
    left: usize,
    overflow: bool,
    smooth: bool,
}

// A one-pixel replicated gutter prevents bilinear filtering across materials.
// Track layout before allocating the cropped atlas.
#[derive(Default)]
struct Atlas {
    slots: HashMap<BlobId, u16>,
    sprites: Vec<(usize, usize, Arc<Texture>)>,
    cursor: [usize; 2],
    size: [usize; 2],
}

impl Atlas {
    fn insert(&mut self, detail: &mut Detail, texture: &Arc<Texture>) -> Option<u16> {
        if let Some(slot) = self.slots.get(&texture.id) {
            return Some(*slot);
        }
        if detail.materials.len() >= 4096 {
            return None;
        }
        let mut rect = [0; 4];
        if texture.vanilla_path.is_none() {
            let w = usize::from(texture.width) + 2;
            let h = usize::from(texture.height) + 2;
            let [mut x, mut y] = self.cursor;
            if x + w > wire::MAX_ATLAS {
                x = 0;
                y = self.size[1];
            }
            if w > wire::MAX_ATLAS || y + h > wire::MAX_ATLAS {
                return None;
            }
            rect = [
                (x + 1) as u16,
                (y + 1) as u16,
                texture.width,
                texture.height,
            ];
            self.sprites.push((x, y, texture.clone()));
            self.cursor = [x + w, y];
            self.size = [self.size[0].max(x + w), self.size[1].max(y + h)];
        }
        let slot = detail.materials.len() as u16;
        self.slots.insert(texture.id, slot);
        detail.materials.push(Material {
            id: texture.id,
            rect,
            vanilla_path: texture.vanilla_path.clone(),
            average: texture.average,
        });
        Some(slot)
    }

    fn finish(self, detail: &mut Detail) {
        let [width, height] = self.size;
        detail.size = [width as u16, height as u16];
        detail.atlas.resize(width * height * 4, 0);
        for (x, y, sprite) in self.sprites {
            let w = usize::from(sprite.width);
            let h = usize::from(sprite.height);
            for j in 0..h + 2 {
                for i in 0..w + 2 {
                    let src = ((j.clamp(1, h) - 1) * w + i.clamp(1, w) - 1) * 4;
                    let dest = ((y + j) * width + x + i) * 4;
                    detail.atlas[dest..dest + 4].copy_from_slice(&sprite.rgba[src..src + 4]);
                }
            }
        }
    }
}

struct Neighborhood {
    chunks: Vec<([i32; 2], ChunkData)>,
    heights: BTreeSet<i32>,
}

#[derive(Default)]
struct Cell<'a> {
    state: Option<&'a BlockState>,
    model: Option<Arc<Model>>,
    biome: Tints,
    light: u8,
    stored_light: u8,
    present: bool,
}

// Light at a full opaque block's own coordinate is often zero. Sample the
// exposed side too, preserving light emitted by the block itself.
fn face_light(cell: &Cell<'_>, outside: &Cell<'_>) -> u8 {
    let a = cell.light;
    let b = outside.stored_light;
    (a & 0xf0).max(b & 0xf0) | (a & 15).max(b & 15)
}

fn sample_light(bytes: Option<&[u8]>, offset: usize, default: u8) -> u8 {
    bytes.map_or(default, |data| {
        (data[offset / 2] >> ((offset % 2) * 4)) & 15
    })
}

/// Sky light where a section stores none, for its own blocks and for the ones
/// they face. `top` is the highest section of the chunk that stores any. The
/// sky above it is open, and a section below it is left out if it is dark. A
/// chunk that stores no sky light at all says nothing about its neighbors.
fn unstored_sky(top: Option<i32>, height: i32) -> (u8, u8) {
    match top {
        Some(top) if height > top => (15, 15),
        Some(_) => (0, 0),
        None => (15, 0),
    }
}

fn seed(x: i32, y: i32, z: i32) -> u64 {
    let v = (x as u64).wrapping_mul(3_129_871) ^ (z as u64).wrapping_mul(116_129_781) ^ y as u64;
    v.wrapping_mul(v)
        .wrapping_mul(42_317_861)
        .wrapping_add(v.wrapping_mul(11))
        >> 16
}

pub(super) fn air(block: &BlockState) -> bool {
    matches!(
        block.name.as_str(),
        "air"
            | "minecraft:air"
            | "minecraft:void_air"
            | "minecraft:cave_air"
            | "minecraft:structure_void"
    )
}

impl Neighborhood {
    fn load(
        maps: &MapStore,
        revision: BlobId,
        tile: &TileId,
        product: &mut Product,
        vanilla: bool,
    ) -> Result<Self> {
        let mut heights = BTreeSet::new();
        let mut chunks = Vec::new();
        let mut retained = 0;
        for dz in -1..=2 {
            for dx in -1..=2 {
                let inside = (0..2).contains(&dx) && (0..2).contains(&dz);
                if !vanilla && !(0..2).contains(&dx) && !(0..2).contains(&dz) {
                    continue;
                }
                let x = tile.x * 2 + dx;
                let z = tile.z * 2 + dz;
                let flags = match maps.chunk(revision, &tile.dimension, ChunkKind::Terrain, x, z)? {
                    Chunk::Absent => wire::ABSENT,
                    Chunk::Corrupt(_) => wire::CORRUPT,
                    Chunk::Unsupported(_) => wire::UNSUPPORTED,
                    Chunk::Empty(mut data) | Chunk::Present(mut data) => {
                        // Only the projection is needed after decoding. Discard original NBT
                        // and account for palette strings, expanded indices and light arrays.
                        retained += data.nbt.len() * 4 + data.sections.len() * 24_576;
                        if retained > 64 << 20 {
                            return Err(Error::Budget);
                        }
                        data.nbt = Vec::new();
                        if vanilla {
                            for blocks in
                                data.sections.values_mut().filter_map(|s| s.blocks.as_mut())
                            {
                                for state in &mut blocks.entries {
                                    let before = state.properties.len();
                                    state.complete_properties();
                                    // Default properties were not charged as part of the
                                    // source NBT. Include the map node and short strings.
                                    let added = state.properties.len() - before;
                                    if added > 0 {
                                        retained += 640 + added * 64;
                                        if retained > 64 << 20 {
                                            return Err(Error::Budget);
                                        }
                                    }
                                }
                            }
                        }
                        if inside {
                            heights.extend(data.sections.iter().filter_map(|(&y, section)| {
                                section
                                    .blocks
                                    .as_ref()
                                    .filter(|p| p.entries.iter().any(|b| !air(b)))
                                    .map(|_| y)
                            }));
                        }
                        chunks.push(([dx, dz], data));
                        wire::EMPTY
                    }
                };
                if matches!(flags, wire::CORRUPT | wire::UNSUPPORTED) {
                    let reason = if flags == wire::CORRUPT {
                        "corrupt"
                    } else {
                        "unsupported"
                    };
                    product
                        .messages
                        .insert(format!("{reason} terrain chunk ({x}, {z})"));
                }
                if inside {
                    for j in 0..16 {
                        for i in 0..16 {
                            product.columns[(dz as usize * 16 + j) * 32 + dx as usize * 16 + i]
                                .flags = flags;
                        }
                    }
                }
            }
        }
        if vanilla && tile.dimension == "minecraft:overworld" && !heights.is_empty() {
            let mut neighborhood: Vec<_> = chunks.iter_mut().map(|(_, data)| data).collect();
            if ChunkData::fill_missing_overworld_light(&mut neighborhood).is_err() {
                product.messages.insert(
                    "Could not fill missing light in this tile. Using saved light where available."
                        .into(),
                );
            }
        }
        Ok(Self { chunks, heights })
    }

    fn layer(&self, y: i32, resources: &mut Resources) -> Vec<Cell<'_>> {
        let mut cells: Vec<_> = (0..STRIDE * STRIDE).map(|_| Cell::default()).collect();
        let by = y.rem_euclid(16) as u8;
        let height = y.div_euclid(16);
        for &([dx, dz], ref chunk) in &self.chunks {
            let stored = |(&y, s): (&i32, &Section)| s.sky_light.is_some().then_some(y);
            let top = chunk.sections.iter().rev().find_map(stored);
            let (own, outside) = unstored_sky(top, height);
            // The open sky above a build has no sections of its own.
            let section = chunk.sections.get(&height);
            let sky = section.and_then(|s| s.sky_light.as_deref());
            let glow = section.and_then(|s| s.block_light.as_deref());
            let range = |d| match d {
                -1 => 15..16,
                2 => 0..1,
                _ => 0..16,
            };
            for bz in range(dz) {
                for bx in range(dx) {
                    let x = (1 + dx * 16 + i32::from(bx)) as usize;
                    let z = (1 + dz * 16 + i32::from(bz)) as usize;
                    let cell = &mut cells[z * STRIDE + x];
                    cell.present = true;
                    let index = (usize::from(by) * 16 + usize::from(bz)) * 16 + usize::from(bx);
                    let glow = sample_light(glow, index, 0);
                    cell.light = sample_light(sky, index, own) << 4 | glow;
                    cell.stored_light = sample_light(sky, index, outside) << 4 | glow;
                    let Some((section, state)) = section.and_then(|section| {
                        let state = section.blocks.as_ref()?.get(bx, by, bz)?;
                        (!air(state)).then_some((section, state))
                    }) else {
                        continue;
                    };
                    cell.state = Some(state);
                    let biome = section
                        .biomes
                        .as_ref()
                        .or(section.noise_biomes.as_ref())
                        .and_then(|b| b.get(bx, by, bz))
                        .map_or("", String::as_str);
                    let hash = seed(
                        chunk.position[0] * 16 + i32::from(bx),
                        y,
                        chunk.position[1] * 16 + i32::from(bz),
                    );
                    let model = resources.block(state, hash);
                    if model.quads.iter().any(|q| q.tinted || q.water) {
                        cell.biome = resources.tints(biome, &state.name, palette(biome));
                    }
                    cell.model = Some(model);
                }
            }
        }
        cells
    }
}

fn tint(biome: &str, water: bool) -> [u8; 3] {
    let (plants, water_color) = match biome.split_once(':').map_or(biome, |(_, path)| path) {
        "swamp" | "mangrove_swamp" => ([104, 132, 66], [75, 120, 110]),
        "desert" | "badlands" | "savanna" => ([190, 177, 88], [72, 152, 193]),
        "taiga" | "snowy_plains" | "frozen_river" => ([122, 161, 125], [68, 98, 171]),
        "forest" | "dark_forest" | "jungle" => ([82, 162, 62], [65, 130, 206]),
        _ => ([144, 188, 88], [66, 122, 215]),
    };
    if water { water_color } else { plants }
}

fn palette(biome: &str) -> Tints {
    Tints {
        plants: tint(biome, false),
        water: tint(biome, true),
    }
}

fn colored(quad: &Quad, biome: Tints) -> [u8; 3] {
    if let Some(dye) = quad.dye {
        dye
    } else if quad.water {
        biome.water
    } else if quad.tinted {
        biome.plants
    } else {
        [255; 3]
    }
}

fn face(
    q: &Quad,
    material: u16,
    placement: u16,
    origin: [f32; 3],
    tint: [u8; 3],
    shades: [Shade; 4],
) -> Face {
    Face {
        material,
        placement,
        vertices: std::array::from_fn(|i| Vertex {
            position: std::array::from_fn(|axis| q.positions[i][axis] + origin[axis]),
            uv: q.uv[i],
            tint: shades[i].tint(tint),
            light: shades[i].light,
        }),
    }
}

// Front-to-back compositing. A glass/water column retains the top height and
// light while showing the solid bed beneath. Empty space never creates a floor.
fn composite(sample: &mut Sample, top: f32, quad: &Quad, biome: Tints, light: u8) {
    let color = quad.texture.average;
    let a = u32::from(sample.rgba[3]);
    let b = (255 - a) * u32::from(color[3]) / 255;
    if b == 0 {
        return;
    }
    if a == 0 {
        sample.height = top;
        sample.flags = (sample.flags & !wire::EMPTY) | wire::OCCUPIED;
        sample.light = light;
    }
    for (i, factor) in colored(quad, biome).into_iter().enumerate() {
        let channel = u32::from(color[i]) * u32::from(factor) / 255;
        sample.rgba[i] = ((a * u32::from(sample.rgba[i]) + b * channel) / (a + b)) as u8;
    }
    sample.rgba[3] = (a + b) as u8;
}

fn top(quad: &Quad) -> f32 {
    quad.positions
        .iter()
        .map(|p| p[1])
        .fold(f32::NEG_INFINITY, f32::max)
}

fn upward(quad: &Quad) -> bool {
    let [a, b, c, _] = quad.positions;
    (b[2] - a[2]) * (c[0] - a[0]) > (b[0] - a[0]) * (c[2] - a[2])
}

impl Builder {
    fn note(&mut self, model: &Model) {
        if self.assets.insert(model.digest)
            && let Some(message) = &model.diagnostic
            && self.product.messages.len() < MAX_FINDINGS
        {
            self.product
                .messages
                .insert(message.chars().take(512).collect());
        }
    }

    fn overflow(&mut self, origin: [f32; 3], asset: &str) -> Result<()> {
        self.overflow = true;
        self.product.messages.insert(format!(
            "geometry or atlas limit exceeded for {}",
            asset.chars().take(256).collect::<String>()
        ));
        let fallback = resources::fallback();
        let detail = &mut self.product.detail;
        for pass in &mut detail.passes {
            let remove = fallback
                .quads
                .len()
                .saturating_sub(self.left)
                .min(pass.len());
            pass.truncate(pass.len() - remove);
            self.left += remove;
        }
        for quad in &fallback.quads {
            let material = self
                .atlas
                .insert(detail, &quad.texture)
                .ok_or(Error::Budget)?;
            detail.passes[quad.pass as usize].push(face(
                quad,
                material,
                wire::TERRAIN,
                origin,
                [255; 3],
                [Shade::flat(0xf0); 4],
            ));
        }
        Ok(())
    }

    fn draw(
        &mut self,
        quad: &Quad,
        origin: [f32; 3],
        placement: u16,
        biome: Tints,
        shades: [Shade; 4],
        asset: &str,
    ) -> Result<()> {
        if self.overflow {
            return Ok(());
        }
        if self.left == 0 {
            return self.overflow(origin, asset);
        }
        let detail = &mut self.product.detail;
        let Some(material) = self.atlas.insert(detail, &quad.texture) else {
            return self.overflow(origin, asset);
        };
        self.left -= 1;
        detail.passes[quad.pass as usize].push(face(
            quad,
            material,
            placement,
            origin,
            colored(quad, biome),
            shades,
        ));
        Ok(())
    }

    fn layer(&mut self, y: i32, layers: [&[Cell<'_>]; 3]) -> Result<()> {
        for z in 1..=32 {
            for x in 1..=32 {
                let index = z * STRIDE + x;
                let cell = &layers[1][index];
                let (Some(model), Some(state)) = (&cell.model, cell.state) else {
                    continue;
                };
                self.note(model);
                let column = (z - 1) * 32 + x - 1;
                if self.overflow && self.product.columns[column].rgba[3] == 255 {
                    continue;
                }
                let mut best: Option<&Quad> = None;
                for quad in &model.quads {
                    if self.product.columns[column].rgba[3] != 255
                        && best
                            .is_none_or(|old| (upward(quad), top(quad)) > (upward(old), top(old)))
                    {
                        best = Some(quad);
                    }
                    if self.overflow {
                        continue;
                    }
                    let mut light = cell.light;
                    if let Some([dx, dy, dz]) = quad.cull {
                        let j = index
                            .checked_add_signed(isize::from(dx) + STRIDE as isize * isize::from(dz))
                            .ok_or(Error::Format)?;
                        let neighbor = &layers[(1 + dy) as usize][j];
                        light = face_light(cell, neighbor);
                        let hidden = neighbor.model.as_ref().is_some_and(|m| m.occludes)
                            || (quad.pass == Pass::Translucent
                                && neighbor.state.is_some_and(|s| {
                                    (quad.water
                                        && (s.name == "minecraft:water"
                                            || s.properties
                                                .get("waterlogged")
                                                .is_some_and(|v| v == "true")))
                                        || (s.name == state.name && s.name.contains("glass"))
                                }));
                        if (dx == -1 && x == 1)
                            || (dx == 1 && x == 32)
                            || (dz == -1 && z == 1)
                            || (dz == 1 && z == 32)
                        {
                            // Unrelated changes inside a neighboring chunk cannot
                            // affect this face. A hidden face uses no light.
                            self.border
                                .update(&[u8::from(hidden), if hidden { 0 } else { light }]);
                        }
                        if hidden {
                            continue;
                        }
                    }
                    let shades = if self.smooth {
                        shade::corners(layers, index, quad, light)
                    } else {
                        [Shade::flat(light); 4]
                    };
                    self.draw(
                        quad,
                        [(x - 1) as f32, y as f32, (z - 1) as f32],
                        wire::TERRAIN,
                        cell.biome,
                        shades,
                        &state.name,
                    )?;
                }
                if let Some(quad) = best {
                    composite(
                        &mut self.product.columns[column],
                        y as f32 + top(quad),
                        quad,
                        cell.biome,
                        face_light(cell, &layers[2][index]),
                    );
                }
            }
        }
        Ok(())
    }

    fn placement(&mut self, slot: u16, id: &str, p: &Placement, model: &Model) -> Result<()> {
        self.note(model);
        let [x, y, z] = p.position.xyz;
        let origin = [x.rem_euclid(32.) as f32, y as f32, z.rem_euclid(32.) as f32];
        for quad in &model.quads {
            self.draw(quad, origin, slot, palette(""), [Shade::flat(0xf0); 4], id)?;
            let index = (origin[2] as usize).min(31) * 32 + (origin[0] as usize).min(31);
            let sample = &mut self.product.columns[index];
            let height = origin[1] + top(quad);
            if quad.texture.average[3] != 0
                && (sample.flags & wire::OCCUPIED == 0 || height > sample.height)
            {
                sample.rgba = [0; 4];
                composite(sample, height, quad, palette(""), 0xf0);
            }
        }
        Ok(())
    }
}

pub(crate) fn build(
    maps: &MapStore,
    revision: BlobId,
    tile: &TileId,
    resources: &mut Resources,
    placements: BTreeMap<String, Placement>,
    max_quads: usize,
) -> Result<Product> {
    resources.start_tile();
    let mut builder = Builder {
        product: Product {
            detail: Detail {
                grid: [tile.x, tile.z],
                ..Detail::default()
            },
            columns: vec![Sample::MISSING; COLUMNS],
            messages: BTreeSet::new(),
            dependencies: Vec::new(),
            border: String::new(),
        },
        atlas: Atlas::default(),
        assets: HashSet::new(),
        border: blake3::Hasher::new(),
        left: max_quads,
        overflow: false,
        smooth: resources.vanilla_enabled(),
    };
    let neighborhood =
        Neighborhood::load(maps, revision, tile, &mut builder.product, builder.smooth)?;
    // Reserve room for a visible marker even if the last sprite exceeds the atlas.
    for quad in &resources::fallback().quads {
        builder
            .atlas
            .insert(&mut builder.product.detail, &quad.texture)
            .ok_or(Error::Budget)?;
    }
    for &section in neighborhood.heights.iter().rev() {
        if !(-65_536..=65_535).contains(&section) {
            builder
                .product
                .messages
                .insert(format!("section {section} exceeds render bounds"));
            continue;
        }
        let base = section * 16;
        let mut above = neighborhood.layer(base + 16, resources);
        let mut current = neighborhood.layer(base + 15, resources);
        for y in (base..base + 16).rev() {
            let below = neighborhood.layer(y - 1, resources);
            builder.layer(y, [&below, &current, &above])?;
            above = current;
            current = below;
        }
    }
    for (index, (id, placement)) in placements.iter().enumerate() {
        builder.placement(index as u16, id, placement, &resources.placement(placement))?;
    }
    builder.product.detail.placements = placements;
    builder.atlas.finish(&mut builder.product.detail);
    builder.product.dependencies = builder.assets.into_iter().map(String::from).collect();
    builder.product.dependencies.sort_unstable();
    builder.product.border = builder.border.finalize().to_hex().to_string();
    Ok(builder.product)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposed_sky_preserves_emission_and_biome_tints_differ() {
        let inside = Cell {
            light: 0x09,
            ..Cell::default()
        };
        let outside = Cell {
            stored_light: 0xd4,
            ..Cell::default()
        };
        assert_eq!(face_light(&inside, &outside), 0xd9);
        assert_ne!(
            tint("minecraft:swamp", false),
            tint("minecraft:savanna", false)
        );
        assert_ne!(
            tint("minecraft:swamp", true),
            tint("minecraft:swamp", false)
        );
        assert_eq!(sample_light(Some(&[0x97]), 0, 0), 7);
        assert_eq!(sample_light(Some(&[0x97]), 1, 0), 9);
        assert_eq!(unstored_sky(Some(3), 4), (15, 15));
        assert_eq!(unstored_sky(Some(3), 2), (0, 0));
        assert_eq!(unstored_sky(None, 4), (15, 0));
    }
}
