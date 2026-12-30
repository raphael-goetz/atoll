//! Browser reader for the immutable ATMD and ATMS v1 formats in
//! `docs/architecture/map-tiles.md`. A report's dependency key locates a
//! tile, while its separate blob digest authenticates the complete payload.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Width and height of a surface grid, including its shared edges.
pub const SIDE: usize = 257;
/// A sample has visible material. Other coverage bits can also be present.
pub const OCCUPIED: u8 = 4;
/// Placement sentinel for block geometry.
pub const TERRAIN: u16 = u16::MAX;
const QUAD_BYTES: usize = 100;
const SAMPLE_BYTES: usize = 10;
const CHUNK: usize = 512 * 1024;

/// Coordinates within one authorized dimension and render report.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct TileId {
    /// Detail is level zero. Surfaces use levels 1 through 16.
    pub level: u8,
    /// East-positive grid coordinate.
    pub x: i32,
    /// South-positive grid coordinate.
    pub z: i32,
}

impl TileId {
    /// Width in blocks, or zero for an unknown level.
    pub fn span(self) -> i64 {
        match self.level {
            0 => 32,
            1..=16 => 256_i64 << (self.level - 1),
            _ => 0,
        }
    }

    /// World origin. Multiply as wide integers before converting to floats.
    pub fn origin(self) -> [f64; 3] {
        let scale = |v| (i64::from(v) * self.span()) as f64;
        [scale(self.x), 0., scale(self.z)]
    }
}

/// A tile sprite or a reference to the authorized report's shared atlas.
#[derive(Debug, Deserialize)]
pub struct Material {
    /// Sprite dependency digest.
    pub id: String,
    /// Pixel origin and size without any gutter.
    pub rect: [u16; 4],
    /// Archive resource hint only. Match by ID and never fetch this path.
    pub vanilla_path: Option<String>,
    /// Representative straight-alpha sRGB color.
    pub average: [u8; 4],
}

/// A quad corner in compact tile-local coordinates.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vertex {
    /// Relative X/Z and absolute world height.
    pub position: [f32; 3],
    /// Sprite-relative texture coordinate.
    pub uv: [f32; 2],
    /// RGB multiplier.
    pub tint: [u8; 3],
    /// Packed sky and block light.
    pub light: u8,
}

/// Two counterclockwise triangles with a shared diagonal between corners 0 and 2.
#[derive(Clone, Debug)]
pub struct Face {
    /// Index in [Detail::materials].
    pub material: u16,
    /// Index in [Detail::placements] or [TERRAIN].
    pub placement: u16,
    /// Four attributed corners.
    pub vertices: [Vertex; 4],
}

/// Terrain and baked decoration geometry.
#[derive(Debug, Default)]
pub struct Detail {
    /// Signed grid X and Z.
    pub grid: [i32; 2],
    /// Opaque, alpha-tested, then translucent geometry.
    pub passes: [Vec<Face>; 3],
    /// Tile-local sprite table.
    pub materials: Vec<Material>,
    /// Sorted permanent IDs. Display transforms are already baked into the mesh.
    pub placements: Vec<String>,
    /// Atlas width and height in pixels.
    pub size: [u16; 2],
    /// Straight-alpha RGBA8 rows.
    pub atlas: Vec<u8>,
    /// Actual geometric extents, including overhanging decorations.
    pub bounds: Option<[[f32; 3]; 2]>,
}

/// A reduced column. Its color and height are only meaningful with [OCCUPIED].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Straight-alpha sRGB color.
    pub rgba: [u8; 4],
    /// Absolute world height.
    pub height: f32,
    /// Packed sky and block light.
    pub light: u8,
    /// Union of absent, empty, occupied, corrupt and unsupported bits.
    pub flags: u8,
}

/// Coarse coverage with one shared row and column along the positive axes.
#[derive(Debug)]
pub struct Surface {
    /// Signed grid X and Z.
    pub grid: [i32; 2],
    /// Surface level in the range 1 through 16.
    pub level: u8,
    /// Row-major samples, X varying fastest.
    pub samples: Vec<Sample>,
}

impl Surface {
    /// Read a core or shared sample without wrapping into the next row.
    pub fn get(&self, x: usize, z: usize) -> Option<Sample> {
        if x >= SIDE || z >= SIDE {
            return None;
        }
        self.samples.get(z * SIDE + x).copied()
    }
}

/// Verified geometry for one report entry.
#[derive(Debug)]
pub enum Tile {
    /// Full mesh, suitable for block picking.
    Detail(Detail),
    /// Temporary or distant surface, suitable only for display.
    Surface(Surface),
}

impl Tile {
    /// Decode synchronously for offline use. Browser frame loops should use [Decoder].
    pub fn decode(id: TileId, digest: &str, data: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Decoder::new(id, digest, data)?;
        loop {
            if let Some(tile) = reader.step()? {
                return Ok(tile);
            }
        }
    }

    /// Grid identity from the verified header.
    pub fn id(&self) -> TileId {
        let (level, [x, z]) = match self {
            Self::Detail(d) => (0, d.grid),
            Self::Surface(s) => (s.level, s.grid),
        };
        TileId { level, x, z }
    }

    /// World origin for this mesh or surface.
    pub fn origin(&self) -> [f64; 3] {
        self.id().origin()
    }

    /// Retained CPU bytes including spare vector capacity, excluding allocator overhead.
    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + match self {
                Self::Surface(s) => s.samples.capacity() * size_of::<Sample>(),
                Self::Detail(d) => {
                    d.passes
                        .iter()
                        .map(|p| p.capacity() * size_of::<Face>())
                        .sum::<usize>()
                        + d.materials.capacity() * size_of::<Material>()
                        + d.materials
                            .iter()
                            .map(|m| {
                                m.id.capacity()
                                    + m.vanilla_path.as_ref().map_or(0, String::capacity)
                            })
                            .sum::<usize>()
                        + d.atlas.capacity()
                        + d.placements.capacity() * size_of::<String>()
                        + d.placements.iter().map(String::capacity).sum::<usize>()
                }
            }
    }
}

/// A rejected preview artifact. No payload data is echoed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DecodeError {
    /// Digest was malformed or did not match the bytes.
    #[error("The map tile failed its integrity check")]
    Digest,
    /// Unsupported, truncated, oversized or inconsistent tile data.
    #[error("The map tile is invalid or uses an unsupported format")]
    Format,
    /// Report and binary grid identities differ.
    #[error("The map tile does not match the selected location")]
    Location,
}

use DecodeError::{Digest, Format, Location};

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (bytes, rest) = self.0.split_first_chunk().ok_or(Format)?;
        self.0 = rest;
        Ok(*bytes)
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.take()?))
    }

    fn count(&mut self) -> Result<usize, DecodeError> {
        Ok(u32::from_le_bytes(self.take()?) as usize)
    }

    fn number(&mut self) -> Result<f32, DecodeError> {
        let n = f32::from_le_bytes(self.take()?);
        n.is_finite().then_some(n).ok_or(Format)
    }

    fn vertex(&mut self) -> Result<Vertex, DecodeError> {
        Ok(Vertex {
            position: [self.number()?, self.number()?, self.number()?],
            uv: [self.number()?, self.number()?],
            tint: self.take()?,
            light: self.take::<1>()?[0],
        })
    }

    fn sample(&mut self) -> Result<Sample, DecodeError> {
        let rgba = self.take()?;
        let height = self.number()?;
        let [light, flags] = self.take()?;
        if flags == 0 || flags & !31 != 0 {
            return Err(Format);
        }
        Ok(Sample {
            rgba,
            height,
            light,
            flags,
        })
    }
}

#[derive(Default)]
struct Header {
    counts: [usize; 3],
    size: [u16; 2],
    metadata: usize,
    pixels: usize,
}

impl Header {
    fn read(id: TileId, data: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader(data);
        let (magic, length) = if id.level == 0 {
            (b"ATMD", 40)
        } else {
            (b"ATMS", 20)
        };
        if &r.take::<4>()? != magic || r.u16()? != 1 || r.u16()? != length {
            return Err(Format);
        }
        if i32::from_le_bytes(r.take()?) != id.x || i32::from_le_bytes(r.take()?) != id.z {
            return Err(Location);
        }
        if id.level != 0 {
            let [level, stride, a, b] = r.take()?;
            if level != id.level {
                return Err(Location);
            }
            if level > 16 || [stride, a, b] != [10, 0, 0] || r.0.len() != SIDE * SIDE * SAMPLE_BYTES
            {
                return Err(Format);
            }
            return Ok(Self::default());
        }
        let counts = [r.count()?, r.count()?, r.count()?];
        let quads = counts
            .into_iter()
            .try_fold(0usize, usize::checked_add)
            .ok_or(Format)?;
        let size = [r.u16()?, r.u16()?];
        let [w, h] = size.map(usize::from);
        let metadata = r.count()?;
        let pixels = r.count()?;
        if quads > 250_000
            || metadata > 4 << 20
            || w > 2048
            || h > 2048
            || pixels != w * h * 4
            || r.0.len() != metadata + pixels + quads * QUAD_BYTES
        {
            return Err(Format);
        }
        Ok(Self {
            counts,
            size,
            metadata,
            pixels,
        })
    }
}

#[derive(Deserialize)]
struct Placement {
    position: Position,
    asset: String,
    item: String,
    revision: String,
    transform: [[f32; 4]; 3],
}

#[derive(Deserialize)]
struct Position {
    dimension: String,
    xyz: [f64; 3],
}

pub(crate) fn parse_digest(text: &str) -> Result<blake3::Hash, DecodeError> {
    if text.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(Digest);
    }
    blake3::Hash::from_hex(text).map_err(|_| Digest)
}

impl Detail {
    fn read(grid: [i32; 2], header: &Header, json: &[u8]) -> Result<Self, DecodeError> {
        let (materials, placements): (Vec<Material>, BTreeMap<String, Placement>) =
            serde_json::from_slice(json).map_err(|_| Format)?;
        if materials.len() > 4096 || placements.len() > 2048 {
            return Err(Format);
        }
        for m in &materials {
            let [x, y, w, h] = m.rect.map(usize::from);
            let [width, height] = header.size.map(usize::from);
            let valid = match &m.vanilla_path {
                Some(path) => {
                    m.rect == [0; 4]
                        && path.starts_with("assets/")
                        && path.ends_with(".png")
                        && !path.contains("..")
                        && !path.contains('\\')
                }
                None => w > 0 && h > 0 && x + w <= width && y + h <= height,
            };
            if !valid || parse_digest(&m.id).is_err() {
                return Err(Format);
            }
        }
        for (id, p) in &placements {
            if id.is_empty()
                || p.position.dimension.is_empty()
                || p.asset.is_empty()
                || p.item.is_empty()
                || parse_digest(&p.revision).is_err()
                || !p.position.xyz.into_iter().all(f64::is_finite)
                || !p.transform.iter().flatten().all(|v| v.is_finite())
            {
                return Err(Format);
            }
        }
        Ok(Self {
            grid,
            materials,
            placements: placements.into_keys().collect(),
            passes: header.counts.map(Vec::with_capacity),
            size: header.size,
            atlas: Vec::with_capacity(header.pixels),
            bounds: None,
        })
    }

    fn decode_faces(&mut self, r: &mut Reader<'_>, counts: [usize; 3]) -> Result<(), DecodeError> {
        let mut remaining = CHUNK / QUAD_BYTES;
        for (pass, count) in self.passes.iter_mut().zip(counts) {
            for _ in 0..remaining.min(count - pass.len()) {
                let material = r.u16()?;
                let placement = r.u16()?;
                if usize::from(material) >= self.materials.len()
                    || (placement != TERRAIN && usize::from(placement) >= self.placements.len())
                {
                    return Err(Format);
                }
                let vertices = [r.vertex()?, r.vertex()?, r.vertex()?, r.vertex()?];
                for v in &vertices {
                    let [min, max] = self.bounds.get_or_insert([v.position; 2]);
                    for (i, &coord) in v.position.iter().enumerate() {
                        min[i] = min[i].min(coord);
                        max[i] = max[i].max(coord);
                    }
                }
                pass.push(Face {
                    material,
                    placement,
                    vertices,
                });
                remaining -= 1;
            }
        }
        Ok(())
    }
}

/// Incremental reader for a single request. Keep at most one decoder active per
/// frame loop and drop it when the corresponding request becomes obsolete.
pub struct Decoder<T = Vec<u8>> {
    id: TileId,
    data: T,
    digest: blake3::Hash,
    header: Header,
    hasher: blake3::Hasher,
    hashed: usize,
    offset: usize,
    tile: Option<Tile>,
    done: bool,
}

impl<T: AsRef<[u8]>> Decoder<T> {
    /// Verify framing, level, location and length caps using at most 40 input bytes.
    pub fn new(id: TileId, digest: &str, data: T) -> Result<Self, DecodeError> {
        Ok(Self {
            id,
            header: Header::read(id, data.as_ref())?,
            data,
            digest: parse_digest(digest)?,
            hasher: blake3::Hasher::new(),
            hashed: 0,
            offset: 0,
            tile: None,
            done: false,
        })
    }

    /// Bytes in flight, including input and the reserved output geometry.
    pub fn bytes(&self) -> usize {
        size_of::<Self>() + self.data.as_ref().len() + self.tile.as_ref().map_or(0, Tile::bytes)
    }

    /// Reserve this much CPU geometry before decoding, then charge the actual
    /// [Tile::bytes] once complete. Input storage has its own transfer budget.
    pub fn geometry_bytes(&self) -> usize {
        if self.id.level != 0 {
            return size_of::<Tile>() + SIDE * SIDE * size_of::<Sample>();
        }
        // Every material and placement needs a 64-byte digest. Allow for
        // geometric vector growth and strings as well as the object headers.
        let entries = self.header.metadata / 64;
        size_of::<Tile>()
            + self.header.pixels
            + self.header.counts.iter().sum::<usize>() * size_of::<Face>()
            + 2 * self.header.metadata
            + (2 * entries + 4).min(4096) * size_of::<Material>()
            + entries.min(2048) * size_of::<String>()
    }

    /// Hash or decode up to 512 KiB per call, except for one bounded metadata
    /// parse of at most 4 MiB. Stop after the first error or completed tile.
    pub fn step(&mut self) -> Result<Option<Tile>, DecodeError> {
        if self.done {
            return Err(Format);
        }
        let result = self.advance();
        self.done = !matches!(result, Ok(None));
        result
    }

    fn advance(&mut self) -> Result<Option<Tile>, DecodeError> {
        let bytes = self.data.as_ref();
        if self.hashed < bytes.len() {
            let end = (self.hashed + CHUNK).min(bytes.len());
            self.hasher.update(&bytes[self.hashed..end]);
            self.hashed = end;
            if end == bytes.len() && self.hasher.finalize() != self.digest {
                return Err(Digest);
            }
            return Ok(None);
        }
        let grid = [self.id.x, self.id.z];
        match &mut self.tile {
            None if self.id.level == 0 => {
                self.offset = 40 + self.header.metadata;
                self.tile = Some(Tile::Detail(Detail::read(
                    grid,
                    &self.header,
                    &bytes[40..self.offset],
                )?));
            }
            None => {
                self.offset = 20;
                self.tile = Some(Tile::Surface(Surface {
                    grid,
                    level: self.id.level,
                    samples: Vec::with_capacity(SIDE * SIDE),
                }));
            }
            Some(Tile::Detail(d)) if d.atlas.len() < self.header.pixels => {
                let n = CHUNK.min(self.header.pixels - d.atlas.len());
                d.atlas
                    .extend_from_slice(&bytes[self.offset..self.offset + n]);
                self.offset += n;
            }
            Some(tile) => {
                let mut r = Reader(&bytes[self.offset..]);
                match tile {
                    Tile::Detail(d) => d.decode_faces(&mut r, self.header.counts)?,
                    Tile::Surface(s) => {
                        for _ in 0..(CHUNK / SAMPLE_BYTES).min(SIDE * SIDE - s.samples.len()) {
                            s.samples.push(r.sample()?);
                        }
                    }
                }
                self.offset = bytes.len() - r.0.len();
            }
        }
        if self.offset == bytes.len() {
            return Ok(self.tile.take());
        }
        Ok(None)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const ID: TileId = TileId {
        level: 0,
        x: -2,
        z: 7,
    };

    fn digest(bytes: &[u8]) -> String {
        blake3::hash(bytes).to_hex().to_string()
    }

    fn detail(counts: [u32; 3]) -> Vec<u8> {
        let metadata = serde_json::json!([[{
            "id": digest(b"synthetic"),
            "rect": [0, 0, 1, 1],
            "average": [80, 120, 40, 255],
            "vanilla_path": null
        }], {}])
        .to_string();
        let mut bytes = b"ATMD\x01\0\x28\0".to_vec();
        bytes.extend(ID.x.to_le_bytes());
        bytes.extend(ID.z.to_le_bytes());
        for n in counts {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend([1, 0, 1, 0]);
        bytes.extend((metadata.len() as u32).to_le_bytes());
        bytes.extend(4_u32.to_le_bytes());
        bytes.extend(metadata.as_bytes());
        bytes.extend([80, 120, 40, 255]);
        for _ in 0..counts.iter().sum::<u32>() {
            bytes.extend([0, 0, 255, 255]);
            for [x, z] in [[0_f32, 0_f32], [0., 1.], [1., 1.], [1., 0.]] {
                for n in [x, 17., z, x, z] {
                    bytes.extend(n.to_le_bytes());
                }
                bytes.extend([255, 255, 255, 0xa2]);
            }
        }
        bytes
    }

    fn surface() -> Vec<u8> {
        let mut bytes = b"ATMS\x01\0\x14\0".to_vec();
        bytes.extend(ID.x.to_le_bytes());
        bytes.extend(ID.z.to_le_bytes());
        bytes.extend([2, 10, 0, 0]);
        for i in 0..SIDE * SIDE {
            bytes.extend([4, 5, 6, 250]);
            bytes.extend((i as f32).to_le_bytes());
            bytes.extend([0xf0, OCCUPIED | 1]);
        }
        bytes
    }

    #[test]
    fn bounded_steps_preserve_passes_and_vertex_attributes() {
        let count = CHUNK / QUAD_BYTES;
        let bytes = detail([2, count as u32, 3]);
        let mut reader = Decoder::new(ID, &digest(&bytes), bytes).unwrap();
        let reserve = reader.geometry_bytes();
        let mut steps = 0;
        let tile = loop {
            let before = reader.hashed + reader.offset;
            let decoded = reader.step().unwrap();
            steps += 1;
            assert!(reader.hashed + reader.offset - before <= CHUNK);
            if let Some(tile) = decoded {
                break tile;
            }
        };
        assert_eq!(steps, 6); // Two hash chunks, metadata, atlas, two face batches.
        assert_eq!(reader.step().unwrap_err(), Format);
        assert!(tile.bytes() <= reserve);
        assert_eq!(tile.id(), ID);
        assert_eq!(tile.origin(), [-64., 0., 224.]);
        let Tile::Detail(d) = tile else {
            unreachable!()
        };
        assert_eq!(d.passes.each_ref().map(Vec::len), [2, count, 3]);
        assert_eq!(d.passes[1][count - 1].vertices[3].light, 0xa2);
        assert_eq!(d.passes[2][2].vertices[2].uv, [1., 1.]);
        assert_eq!(d.bounds, Some([[0., 17., 0.], [1., 17., 1.]]));
        assert_eq!(d.atlas, [80, 120, 40, 255]);
    }

    #[test]
    fn malformed_meshes_and_wrong_report_are_rejected() {
        let bytes = detail([1, 0, 0]);
        let start = bytes.len() - QUAD_BYTES;
        assert_eq!(
            Tile::decode(ID, &digest(b"other"), &bytes).unwrap_err(),
            Digest
        );
        assert_eq!(
            Tile::decode(TileId { z: 8, ..ID }, &digest(&bytes), &bytes).unwrap_err(),
            Location
        );
        for (offset, replacement) in [
            (0, b"FAIL".as_slice()),
            (4, &[2]),
            (6, &[41]),
            (16, &[255; 12]),
            (28, &2049_u16.to_le_bytes()),
            (32, &[255; 4]),
            (36, &[5]),
            (40, b"{"),
            (start, &[1]),
            (start + 2, &[0, 0]),
            (start + 4, &f32::NAN.to_le_bytes()),
            (start + 16, &f32::INFINITY.to_le_bytes()),
        ] {
            let mut corrupted = bytes.clone();
            corrupted[offset..offset + replacement.len()].copy_from_slice(replacement);
            assert_eq!(
                Tile::decode(ID, &digest(&corrupted), &corrupted).unwrap_err(),
                Format
            );
        }
        for end in [0, 3, 17, 39, bytes.len() - 1] {
            assert!(Tile::decode(ID, &digest(&bytes[..end]), &bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(
            Tile::decode(ID, &digest(&trailing), &trailing).unwrap_err(),
            Format
        );
    }

    #[test]
    fn surface_keeps_apron_and_partial_coverage() {
        let id = TileId { level: 2, ..ID };
        let bytes = surface();
        let tile = Tile::decode(id, &digest(&bytes), &bytes).unwrap();
        assert_eq!(tile.origin(), [-1024., 0., 3584.]);
        assert_eq!(tile.id(), id);
        let Tile::Surface(s) = tile else {
            unreachable!()
        };
        assert_eq!(s.get(256, 256).unwrap().height, 66_048.);
        assert_eq!(s.get(256, 0).unwrap().flags, 5);
        assert_eq!(s.get(257, 0), None);
        for (offset, replacement) in [
            (16, &[1_u8][..]),
            (17, &[9]),
            (18, &[1]),
            (24, &f32::NEG_INFINITY.to_le_bytes()),
            (29, &[0]),
            (bytes.len() - 1, &[32]),
        ] {
            let mut corrupted = bytes.clone();
            corrupted[offset..offset + replacement.len()].copy_from_slice(replacement);
            assert!(Tile::decode(id, &digest(&corrupted), &corrupted).is_err());
        }
    }
}
