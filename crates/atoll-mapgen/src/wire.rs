//! Version-one little-endian tile codecs. All lengths are checked before bulk
//! allocation. The browser only needs the format in `docs/architecture/map-tiles.md`.
use std::collections::BTreeMap;

use atoll_store::BlobId;
use atoll_world::Placement;
use serde::{Deserialize, Serialize};

use crate::{Coverage, Error, Result};

/// One or more unsaved source samples.
pub const ABSENT: u8 = 1;
/// Explicitly stored air.
pub const EMPTY: u8 = 2;
/// At least one visible surface.
pub const OCCUPIED: u8 = 4;
/// Malformed source data.
pub const CORRUPT: u8 = 8;
/// Unsupported source format.
pub const UNSUPPORTED: u8 = 16;
/// No placement associated with this face.
pub const TERRAIN: u16 = u16::MAX;
/// Interior plus one positive X and Z overlap.
pub const SIDE: usize = 257;
pub(crate) const MAX_QUADS: usize = 250_000;
pub(crate) const MAX_ATLAS: usize = 2048;
const MAX_METADATA: usize = 4 << 20;
const HEADER: u16 = 40;

#[derive(Clone, Debug, Serialize, Deserialize)]
/// Sprite binding. No Mojang texture bytes are distributed in the atlas.
pub struct Material {
    /// Digest of the source sprite.
    pub id: BlobId,
    /// Atlas X, Y, width and height in pixels. Zero for client-local textures.
    pub rect: [u16; 4],
    /// Resource path in a viewer's own client archive.
    pub vanilla_path: Option<String>,
    /// Original palette or representative RGBA swatch.
    pub average: [u8; 4],
}

/// One attributed corner, in blocks and sprite-relative UV units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// X and Z relative to the tile, absolute Y.
    pub position: [f32; 3],
    /// U and V relative to the unpadded sprite.
    pub uv: [f32; 2],
    /// RGB multiplier, 255 is neutral.
    pub tint: [u8; 3],
    /// Block light in the low nibble, sky light in the high nibble.
    pub light: u8,
}

/// Counterclockwise quad. Use indices 0,1,2 and 0,2,3.
#[derive(Clone, Debug)]
pub struct Face {
    /// Zero-based index in the material table.
    pub material: u16,
    /// Index in the sorted placement map, or [TERRAIN].
    pub placement: u16,
    /// Four corners in winding order.
    pub vertices: [Vertex; 4],
}

/// A 32-block detailed tile. Each pass is contiguous on the wire.
#[derive(Debug, Default)]
pub struct Detail {
    /// Signed grid coordinates, X then Z.
    pub grid: [i32; 2],
    /// Opaque, alpha-tested, then translucent.
    pub passes: [Vec<Face>; 3],
    /// Sprite table in order of first use.
    pub materials: Vec<Material>,
    /// Original immutable placement metadata, sorted by ID.
    pub placements: BTreeMap<String, Placement>,
    /// Width and height in pixels.
    pub size: [u16; 2],
    /// Row-major straight-alpha RGBA8, without row padding.
    pub atlas: Vec<u8>,
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (bytes, rest) = data.split_first_chunk().ok_or(Error::Format)?;
    *data = rest;
    Ok(*bytes)
}

fn number(data: &mut &[u8]) -> Result<f32> {
    let value = f32::from_le_bytes(take(data)?);
    value.is_finite().then_some(value).ok_or(Error::Format)
}

fn prefix(magic: &[u8; 4], header: u16, grid: [i32; 2]) -> Vec<u8> {
    let mut out = magic.to_vec();
    out.extend(1u16.to_le_bytes());
    out.extend(header.to_le_bytes());
    for coordinate in grid {
        out.extend(coordinate.to_le_bytes());
    }
    out
}

fn read_prefix(data: &mut &[u8], magic: &[u8; 4], header: u16) -> Result<[i32; 2]> {
    if take::<4>(data)? != *magic
        || u16::from_le_bytes(take(data)?) != 1
        || u16::from_le_bytes(take(data)?) != header
    {
        return Err(Error::Format);
    }
    Ok([
        i32::from_le_bytes(take(data)?),
        i32::from_le_bytes(take(data)?),
    ])
}

impl Detail {
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let metadata = serde_json::to_vec(&(&self.materials, &self.placements))?;
        if metadata.len() > MAX_METADATA {
            return Err(Error::Budget);
        }
        let mut out = prefix(b"ATMD", HEADER, self.grid);
        for pass in &self.passes {
            out.extend((pass.len() as u32).to_le_bytes());
        }
        for axis in self.size {
            out.extend(axis.to_le_bytes());
        }
        out.extend((metadata.len() as u32).to_le_bytes());
        out.extend((self.atlas.len() as u32).to_le_bytes());
        let count = self.passes.iter().map(Vec::len).sum::<usize>();
        out.reserve_exact(metadata.len() + self.atlas.len() + count * 100);
        out.extend(metadata);
        out.extend(&self.atlas);
        for face in self.passes.iter().flatten() {
            out.extend(face.material.to_le_bytes());
            out.extend(face.placement.to_le_bytes());
            for v in face.vertices {
                for n in v.position.into_iter().chain(v.uv) {
                    out.extend(n.to_le_bytes());
                }
                out.extend(v.tint);
                out.push(v.light);
            }
        }
        Ok(out)
    }

    /// Check framing, bounds, atlas rectangles, numeric values and indices.
    pub fn decode(mut data: &[u8]) -> Result<Self> {
        let grid = read_prefix(&mut data, b"ATMD", HEADER)?;
        let mut counts = [0; 3];
        let mut remaining = MAX_QUADS;
        for count in &mut counts {
            *count = u32::from_le_bytes(take(&mut data)?) as usize;
            remaining = remaining.checked_sub(*count).ok_or(Error::Format)?;
        }
        let size = [
            u16::from_le_bytes(take(&mut data)?),
            u16::from_le_bytes(take(&mut data)?),
        ];
        let metadata = u32::from_le_bytes(take(&mut data)?) as usize;
        let pixels = u32::from_le_bytes(take(&mut data)?) as usize;
        let [w, h] = size.map(usize::from);
        if w > MAX_ATLAS
            || h > MAX_ATLAS
            || pixels != w * h * 4
            || metadata > MAX_METADATA
            || data.len() != metadata + pixels + (MAX_QUADS - remaining) * 100
        {
            return Err(Error::Format);
        }
        let (json, rest) = data.split_at(metadata);
        let (materials, placements): (Vec<Material>, BTreeMap<String, Placement>) =
            serde_json::from_slice(json)?;
        if materials.len() > usize::from(u16::MAX) || placements.len() > usize::from(TERRAIN) {
            return Err(Error::Format);
        }
        for material in &materials {
            let [x, y, width, height] = material.rect.map(usize::from);
            if let Some(path) = &material.vanilla_path {
                if material.rect != [0; 4]
                    || !path.starts_with("assets/")
                    || !path.ends_with(".png")
                    || path.contains("..")
                    || path.contains('\\')
                {
                    return Err(Error::Format);
                }
            } else if width == 0 || height == 0 || x + width > w || y + height > h {
                return Err(Error::Format);
            }
        }
        let (atlas, mut data) = rest.split_at(pixels);
        let mut passes = [Vec::new(), Vec::new(), Vec::new()];
        for (pass, count) in passes.iter_mut().zip(counts) {
            pass.reserve_exact(count);
            for _ in 0..count {
                let material = u16::from_le_bytes(take(&mut data)?);
                let placement = u16::from_le_bytes(take(&mut data)?);
                if usize::from(material) >= materials.len()
                    || (placement != TERRAIN && usize::from(placement) >= placements.len())
                {
                    return Err(Error::Format);
                }
                let mut vertex = || -> Result<Vertex> {
                    Ok(Vertex {
                        position: [number(&mut data)?, number(&mut data)?, number(&mut data)?],
                        uv: [number(&mut data)?, number(&mut data)?],
                        tint: take(&mut data)?,
                        light: take::<1>(&mut data)?[0],
                    })
                };
                pass.push(Face {
                    material,
                    placement,
                    vertices: [vertex()?, vertex()?, vertex()?, vertex()?],
                });
            }
        }
        Ok(Self {
            grid,
            passes,
            materials,
            placements,
            size,
            atlas: atlas.to_vec(),
        })
    }
}

/// A column, or aggregate of covered columns at a coarser scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Straight-alpha color of visible material.
    pub rgba: [u8; 4],
    /// World-space top Y, meaningful only with [OCCUPIED].
    pub height: f32,
    /// Packed sky and block light, as in [Vertex].
    pub light: u8,
    /// Union of contributor coverage bits.
    pub flags: u8,
}

impl Sample {
    pub(crate) const MISSING: Self = Self {
        rgba: [0; 4],
        height: 0.,
        light: 0,
        flags: ABSENT,
    };

    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend(self.rgba);
        out.extend(self.height.to_le_bytes());
        out.extend([self.light, self.flags]);
    }

    pub(crate) fn decode(data: &mut &[u8]) -> Result<Self> {
        let rgba = take(data)?;
        let height = number(data)?;
        let [light, flags] = take(data)?;
        if flags == 0 || flags & !31 != 0 {
            return Err(Error::Format);
        }
        Ok(Self {
            rgba,
            height,
            light,
            flags,
        })
    }
}

/// One surface level with a shared east edge, south edge and southeast corner.
#[derive(Debug)]
pub struct Surface {
    /// Signed grid position, X then Z.
    pub grid: [i32; 2],
    /// Level 1 spans 256 blocks.
    pub level: u8,
    pub(crate) samples: Vec<Sample>,
}

impl Surface {
    /// Read a core or shared sample, including index 256.
    pub fn get(&self, x: usize, z: usize) -> Option<Sample> {
        (x < SIDE && z < SIDE).then(|| self.samples[z * SIDE + x])
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = prefix(b"ATMS", 20, self.grid);
        out.extend([self.level, 10, 0, 0]);
        out.reserve_exact(SIDE * SIDE * 10);
        for sample in &self.samples {
            sample.encode(&mut out);
        }
        out
    }

    /// Decode exactly one surface tile, rejecting unknown versions and flags.
    pub fn decode(mut data: &[u8]) -> Result<Self> {
        let grid = read_prefix(&mut data, b"ATMS", 20)?;
        let [level, stride, a, b] = take(&mut data)?;
        if !(1..=16).contains(&level)
            || [stride, a, b] != [10, 0, 0]
            || data.len() != SIDE * SIDE * 10
        {
            return Err(Error::Format);
        }
        let samples = (0..SIDE * SIDE)
            .map(|_| Sample::decode(&mut data))
            .collect::<Result<_>>()?;
        Ok(Self {
            grid,
            level,
            samples,
        })
    }
}

impl Coverage {
    pub(crate) fn count(&mut self, sample: Sample) {
        self.occupied += u32::from(sample.flags & OCCUPIED != 0);
        self.empty += u32::from(sample.flags & EMPTY != 0);
        self.absent += u32::from(sample.flags & ABSENT != 0);
        self.corrupt += u32::from(sample.flags & CORRUPT != 0);
        self.unsupported += u32::from(sample.flags & UNSUPPORTED != 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_invalid_lengths_references_floats_and_flags() -> Result<()> {
        let mut tile = Detail {
            size: [1, 1],
            atlas: vec![255; 4],
            materials: vec![Material {
                id: BlobId::digest(b"white"),
                rect: [0, 0, 1, 1],
                vanilla_path: None,
                average: [255; 4],
            }],
            ..Default::default()
        };
        tile.passes[1].push(Face {
            material: 0,
            placement: TERRAIN,
            vertices: [Vertex {
                position: [0.; 3],
                uv: [0.; 2],
                tint: [255; 3],
                light: 0x9e,
            }; 4],
        });
        let bytes = tile.encode()?;
        let start = bytes.len() - 100;
        assert_eq!(Detail::decode(&bytes)?.passes[1][0].vertices[0].light, 0x9e);
        for (offset, invalid) in [
            (0, b"XXXX".as_slice()),
            (4, &[2]),
            (16, &u32::MAX.to_le_bytes()),
            (32, &u32::MAX.to_le_bytes()),
            (36, &u32::MAX.to_le_bytes()),
            (start, &[1]),
            (start + 2, &[0, 0]),
            (start + 4, &f32::NAN.to_le_bytes()),
        ] {
            let mut mutated = bytes.clone();
            mutated[offset..offset + invalid.len()].copy_from_slice(invalid);
            assert!(Detail::decode(&mutated).is_err());
        }
        let mut data = Surface {
            grid: [-1, 2],
            level: 2,
            samples: vec![Sample::MISSING; SIDE * SIDE],
        }
        .encode();
        for flag in [0, 32, 255] {
            data[29] = flag;
            assert!(Surface::decode(&data).is_err());
        }
        Ok(())
    }
}
