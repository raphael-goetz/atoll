//! Bounded [Sponge v3](https://github.com/SpongePowered/Schematic-Specification/blob/master/versions/schematic-3.md)
//! interchange. Unedited fields retain their original NBT bytes. The two
//! horizontal operations support ordinary stairs, chests and simple item
//! displays. More complex directional payloads require a game-aware editor.

use std::{
    collections::BTreeSet,
    io::{self, Write},
    ops::Range,
};

use flate2::{Compression, write::GzEncoder};

use super::{Compound, MAX_NBT_BYTES, Result, Tag, check_version, invalid, nbt};

const MAX_VOLUME: usize = 2_097_152;

/// One operation about the paste origin. Chain operations for other rotations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transform {
    /// Reflect the X coordinate.
    MirrorX,
    /// Rotate clockwise looking down on the XZ plane, sending north to east.
    Clockwise,
}

/// A validated schematic. Coordinates and dimensions are in X,Y,Z order.
#[derive(Clone)]
pub struct Schematic {
    bytes: Vec<u8>,
    size: [u16; 3],
    offset: [i32; 3],
    version: i32,
}

impl Schematic {
    /// Read a gzip-compressed v3 file. The caller resolves complete block-state
    /// strings against its pinned registry, including all named properties.
    /// Custom items in the file lose their identity and stay as plain items.
    pub fn import(gzip: &[u8], known: impl Fn(&str) -> bool) -> Result<Self> {
        if gzip.len() > MAX_NBT_BYTES {
            return Err(invalid("Schematic", "compressed input too large"));
        }
        let bytes = crate::region::expand("Schematic", 1, gzip)
            .map_err(|_| invalid("Schematic", "invalid or oversized gzip stream"))?;
        let bytes = super::without_identities(&bytes, true)?.unwrap_or(bytes);
        Self::read(bytes, &known)
    }

    /// Check an uncompressed document that the caller has written.
    pub fn from_nbt(bytes: Vec<u8>, known: impl Fn(&str) -> bool) -> Result<Self> {
        Self::read(bytes, &known)
    }

    fn read(bytes: Vec<u8>, known: &dyn Fn(&str) -> bool) -> Result<Self> {
        let doc = nbt::root(&bytes)?;
        let root = body(&doc)?;
        if root.int("Version")? != Some(3) {
            return Err(invalid("Version", "expected Sponge version 3"));
        }
        let version = root
            .int("DataVersion")?
            .ok_or_else(|| invalid("DataVersion", "missing version"))?;
        check_version(version)?;
        let dimension = |key: &str| match root.get(key) {
            Some(Tag::Short(n)) if *n != 0 => Ok(*n as u16),
            _ => Err(invalid(key, "expected a positive unsigned short")),
        };
        let size = [
            dimension("Width")?,
            dimension("Height")?,
            dimension("Length")?,
        ];
        let offset = root
            .get("Offset")
            .map(|tag| triple(tag, "Offset"))
            .transpose()?
            .unwrap_or_default();
        let mut edit = Edit {
            size,
            op: None,
            patches: Vec::new(),
        };
        edit.contents(root, known)?;
        Ok(Self {
            bytes,
            size,
            offset,
            version,
        })
    }

    /// Original or transformed named NBT document.
    pub fn nbt(&self) -> &[u8] {
        &self.bytes
    }

    /// Java format version used by blocks and entities.
    pub fn data_version(&self) -> i32 {
        self.version
    }

    /// Volume extents, ordered X,Y,Z.
    pub fn size(&self) -> [u16; 3] {
        self.size
    }

    /// First block's coordinates relative to the paste origin.
    pub fn offset(&self) -> [i32; 3] {
        self.offset
    }

    /// Write a gzip-compressed `.schem` file, including unknown tags.
    pub fn export(&self) -> io::Result<Vec<u8>> {
        let mut out = GzEncoder::new(Vec::new(), Compression::default());
        out.write_all(&self.bytes)?;
        out.finish()
    }

    /// Transform positions, samples and supported orientations together, then
    /// validate the resulting palette against the caller's registry.
    pub fn transformed(&self, op: Transform, known: impl Fn(&str) -> bool) -> Result<Self> {
        let doc = nbt::root(&self.bytes)?;
        let root = body(&doc)?;
        let mut edit = Edit {
            size: self.size,
            op: Some(op),
            patches: Vec::new(),
        };
        let [w, _, l] = self.size;
        let [x, y, z] = self.offset;
        let reflect = |offset: i32, width: u16| {
            i32::try_from(1 - i64::from(width) - i64::from(offset))
                .map_err(|_| invalid("Offset", "coordinate overflow"))
        };
        let offset = match op {
            Transform::MirrorX => [reflect(x, w)?, y, z],
            Transform::Clockwise => {
                edit.replace(root, "Width", l.to_be_bytes().into())?;
                edit.replace(root, "Length", w.to_be_bytes().into())?;
                [reflect(z, l)?, y, x]
            }
        };
        if root.get("Offset").is_some() {
            edit.replace(root, "Offset", ints(offset))?;
        } else {
            let at = root.span.end - 1;
            let mut field = b"\x0b\0\x06Offset".to_vec();
            field.extend(ints(offset));
            edit.patches.push((at..at, field));
        }
        edit.contents(root, &known)?;
        edit.patches.sort_unstable_by_key(|(span, _)| span.start);
        let mut bytes = Vec::new();
        let mut start = 0;
        for (span, value) in edit.patches {
            bytes.extend_from_slice(&self.bytes[start..span.start]);
            bytes.extend(value);
            start = span.end;
        }
        bytes.extend_from_slice(&self.bytes[start..]);
        Self::read(bytes, &known)
    }
}

fn body<'a>(doc: &'a Compound<'_>) -> Result<&'a Compound<'a>> {
    doc.child("Schematic")?
        .ok_or_else(|| invalid("Schematic", "missing compound"))
}

fn triple(value: &Tag<'_>, path: &str) -> Result<[i32; 3]> {
    if let Tag::Ints(bytes) = value
        && let [x, y, z] = bytes.as_chunks::<4>().0
    {
        return Ok([*x, *y, *z].map(i32::from_be_bytes));
    }
    Err(invalid(path, "expected three integers"))
}

fn ints(position: [i32; 3]) -> Vec<u8> {
    let mut out = 3_i32.to_be_bytes().to_vec();
    out.extend(position.into_iter().flat_map(i32::to_be_bytes));
    out
}

struct Edit {
    size: [u16; 3],
    op: Option<Transform>,
    patches: Vec<(Range<usize>, Vec<u8>)>,
}

impl Edit {
    fn replace(&mut self, root: &Compound<'_>, key: &str, bytes: Vec<u8>) -> Result<()> {
        let field = root
            .fields
            .get(key.as_bytes())
            .ok_or_else(|| invalid(key, "missing field"))?;
        self.patches.push((field.span.clone(), bytes));
        Ok(())
    }

    fn contents(&mut self, root: &Compound<'_>, known: &dyn Fn(&str) -> bool) -> Result<()> {
        let volume = self
            .size
            .into_iter()
            .try_fold(1_usize, |n, d| n.checked_mul(usize::from(d)))
            .filter(|&n| n <= MAX_VOLUME)
            .ok_or_else(|| invalid("Schematic", "volume limit exceeded"))?;
        for key in ["Blocks", "Biomes"] {
            let Some(container) = root.child(key)? else {
                continue;
            };
            let palette = container
                .child("Palette")?
                .ok_or_else(|| invalid(key, "missing palette"))?;
            let mut ids = BTreeSet::new();
            for (&name, field) in &palette.fields {
                let Tag::Int(id) = field.value else {
                    return Err(invalid(key, "expected palette index"));
                };
                if id < 0 || !ids.insert(id as u32) {
                    return Err(invalid(key, "invalid or duplicate palette index"));
                }
                let name =
                    str::from_utf8(name).map_err(|_| invalid(key, "invalid palette name"))?;
                if name.is_empty() || (key == "Blocks" && !known(name)) {
                    return Err(invalid(
                        format!("{key}.Palette[{id}]"),
                        "unknown palette entry",
                    ));
                }
                if key == "Blocks"
                    && let Some(op) = self.op
                {
                    let updated = orient(name, op).ok_or_else(|| {
                        invalid(
                            format!("Blocks.Palette[{id}]"),
                            "unsupported block orientation",
                        )
                    })?;
                    let end = field.span.start;
                    let len = u16::try_from(updated.len())
                        .map_err(|_| invalid("Blocks.Palette", "transformed name too long"))?;
                    let mut replacement = len.to_be_bytes().to_vec();
                    replacement.extend(updated.as_bytes());
                    self.patches.push((end - name.len() - 2..end, replacement));
                }
            }
            let Some(Tag::Bytes(bytes)) = container.get("Data") else {
                return Err(invalid(key, "missing byte array"));
            };
            let mut input = *bytes;
            let mut reordered = self.op.map(|_| vec![0_u32; volume]);
            let [w, _, l] = self.size.map(usize::from);
            for i in 0..volume {
                let id = varint(&mut input)
                    .filter(|id| ids.contains(id))
                    .ok_or_else(|| {
                        invalid(format!("{key}.Data[{i}]"), "invalid palette reference")
                    })?;
                if let (Some(op), Some(output)) = (self.op, &mut reordered) {
                    let layer = i / (w * l) * w * l;
                    let (x, z) = (i % w, i / w % l);
                    let dest = match op {
                        Transform::MirrorX => z * w + w - 1 - x,
                        Transform::Clockwise => x * l + l - 1 - z,
                    };
                    output[layer + dest] = id;
                }
            }
            if !input.is_empty() {
                return Err(invalid(key, "trailing palette data"));
            }
            if let Some(output) = reordered {
                let mut bytes = vec![0; 4];
                for mut id in output {
                    while id >= 128 {
                        bytes.push(id as u8 | 128);
                        id >>= 7;
                    }
                    bytes.push(id as u8);
                }
                let len = (bytes.len() - 4) as u32;
                bytes[..4].copy_from_slice(&len.to_be_bytes());
                self.replace(container, "Data", bytes)?;
            }
            if key == "Blocks" {
                for entry in container.list("BlockEntities", 10)? {
                    self.block_entity(entry.compound("BlockEntities")?)?;
                }
            }
        }
        for entry in root.list("Entities", 10)? {
            self.entity(entry.compound("Entities")?)?;
        }
        Ok(())
    }

    fn block_entity(&mut self, entry: &Compound<'_>) -> Result<()> {
        let id = entry
            .text("Id")?
            .ok_or_else(|| invalid("BlockEntities.Id", "missing identifier"))?;
        let pos = entry
            .get("Pos")
            .ok_or_else(|| invalid("BlockEntities.Pos", "missing position"))?;
        let pos = triple(pos, "BlockEntities.Pos")?;
        entry.child("Data")?;
        if pos
            .into_iter()
            .zip(self.size)
            .any(|(x, n)| x < 0 || x >= i32::from(n))
        {
            return Err(invalid("BlockEntities.Pos", "outside schematic"));
        }
        if let Some(op) = self.op {
            if !matches!(
                id,
                "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel"
            ) {
                return Err(invalid(
                    "BlockEntities.Id",
                    "unsupported block entity transform",
                ));
            }
            let [x, y, z] = pos;
            let [w, _, l] = self.size.map(i32::from);
            let updated = match op {
                Transform::MirrorX => [w - 1 - x, y, z],
                Transform::Clockwise => [l - 1 - z, y, x],
            };
            self.replace(entry, "Pos", ints(updated))?;
        }
        Ok(())
    }

    fn entity(&mut self, entry: &Compound<'_>) -> Result<()> {
        let id = entry
            .text("Id")?
            .ok_or_else(|| invalid("Entities.Id", "missing identifier"))?;
        let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = entry.list("Pos", 6)? else {
            return Err(invalid("Entities.Pos", "expected three doubles"));
        };
        if ![x, y, z].into_iter().all(|n| n.is_finite()) {
            return Err(invalid("Entities.Pos", "non-finite coordinate"));
        }
        let data = entry.child("Data")?;
        let Some(op) = self.op else {
            return Ok(());
        };
        let unsupported = || {
            invalid(
                "Entities.Data",
                "requires a simple item display with explicit rotation",
            )
        };
        let data = data.ok_or_else(unsupported)?;
        if id != "minecraft:item_display"
            || data
                .fields
                .keys()
                .any(|key| !matches!(*key, b"Rotation" | b"item" | b"item_display"))
        {
            return Err(unsupported());
        }
        let [Tag::Float(yaw), Tag::Float(pitch)] = data.list("Rotation", 5)? else {
            return Err(unsupported());
        };
        if !yaw.is_finite() || !pitch.is_finite() {
            return Err(unsupported());
        }
        let [w, _, l] = self.size.map(f64::from);
        let (position, yaw) = match op {
            Transform::MirrorX => ([w - x, *y, *z], -*yaw),
            Transform::Clockwise => ([l - z, *y, *x], yaw + 90.0),
        };
        let mut pos = vec![6, 0, 0, 0, 3];
        pos.extend(position.into_iter().flat_map(f64::to_be_bytes));
        self.replace(entry, "Pos", pos)?;
        let mut rotation = vec![5, 0, 0, 0, 2];
        rotation.extend(yaw.rem_euclid(360.0).to_be_bytes());
        rotation.extend(pitch.to_be_bytes());
        self.replace(data, "Rotation", rotation)
    }
}

fn varint(bytes: &mut &[u8]) -> Option<u32> {
    let mut n = 0_u32;
    for shift in (0..=28).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift == 28 && byte > 7 {
            return None;
        }
        n |= u32::from(byte & 127) << shift;
        if byte & 128 == 0 {
            return Some(n);
        }
    }
    None
}

fn orient(state: &str, op: Transform) -> Option<String> {
    let Some((name, properties)) = state.split_once('[') else {
        return matches!(
            state,
            "minecraft:stone" | "minecraft:air" | "minecraft:dirt"
        )
        .then(|| state.to_owned());
    };
    if !name.starts_with("minecraft:")
        || !(name.ends_with("_stairs")
            || matches!(
                name,
                "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel"
            ))
    {
        return None;
    }
    let mut out = Vec::new();
    let mut facing = false;
    for field in properties.strip_suffix(']')?.split(',') {
        let (key, value) = field.split_once('=')?;
        let updated = match key {
            "facing" => {
                facing = true;
                match (op, value) {
                    (_, "up" | "down") => value,
                    (Transform::Clockwise, "north") => "east",
                    (Transform::Clockwise, "south") => "west",
                    (Transform::Clockwise, "east") => "south",
                    (Transform::Clockwise, "west") => "north",
                    (Transform::MirrorX, "east") => "west",
                    (Transform::MirrorX, "west") => "east",
                    (Transform::MirrorX, "north" | "south") => value,
                    _ => return None,
                }
            }
            "type" | "shape" if op == Transform::MirrorX => match value {
                "left" => "right",
                "right" => "left",
                "inner_left" => "inner_right",
                "inner_right" => "inner_left",
                "outer_left" => "outer_right",
                "outer_right" => "outer_left",
                "single" | "straight" => value,
                _ => return None,
            },
            "type" | "shape" | "waterlogged" | "half" | "open" => value,
            _ => return None,
        };
        out.push(format!("{key}={updated}"));
    }
    facing.then(|| format!("{name}[{}]", out.join(",")))
}
