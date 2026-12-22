//! What a validated schematic holds, as values. [`Schematic`] keeps the
//! document's bytes for interchange; an editor needs its blocks, block
//! entities and displays instead.

use super::{Compound, Result, Tag, invalid, nbt, schematic::Schematic};

/// Entities a build tool can place, turn and take back.
const DISPLAYS: [&str; 3] = [
    "minecraft:block_display",
    "minecraft:item_display",
    "minecraft:text_display",
];

/// A schematic's blocks, block entities and displays.
#[derive(Clone, Debug, PartialEq)]
pub struct Contents {
    /// Complete block-state strings.
    pub palette: Vec<String>,
    /// Indexes into the palette, ordered by Y, then Z, then X.
    pub blocks: Vec<u32>,
    /// Block entities, each inside the volume.
    pub block_entities: Vec<BlockEntity>,
    /// Display entities.
    pub displays: Vec<Display>,
    /// Identifiers of entities that are no displays and of the displays'
    /// passengers, in document order.
    pub other_entities: Vec<String>,
}

/// Data of one block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockEntity {
    /// Block relative to the lowest corner.
    pub position: [u16; 3],
    /// Unnamed NBT compound: the tag type, `id` and the data. The right to run
    /// commands (`allow_op_features` on signs) is taken out: a file from
    /// outside must not grant it.
    pub nbt: Vec<u8>,
}

/// One display entity.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// Position relative to the lowest corner.
    pub position: [f64; 3],
    /// Yaw and pitch in degrees.
    pub rotation: [f32; 2],
    /// Unnamed NBT compound with `id`, without position, rotation, UUID and
    /// passengers.
    pub nbt: Vec<u8>,
    /// Whether the display has its own transformation, which a mirror image
    /// would have to change.
    pub transformed: bool,
}

impl Schematic {
    /// Read the validated document into values.
    pub fn contents(&self) -> Result<Contents> {
        let doc = nbt::root(self.nbt())?;
        let root = doc
            .child("Schematic")?
            .ok_or_else(|| invalid("Schematic", "missing compound"))?;
        let mut out = Contents {
            palette: Vec::new(),
            blocks: Vec::new(),
            block_entities: Vec::new(),
            displays: Vec::new(),
            other_entities: Vec::new(),
        };
        if let Some(blocks) = root.child("Blocks")? {
            self.blocks(blocks, &mut out)?;
        }
        for entry in root.list("Entities", 10)? {
            self.entity(entry.compound("Entities")?, &mut out)?;
        }
        Ok(out)
    }

    fn blocks(&self, blocks: &Compound<'_>, out: &mut Contents) -> Result<()> {
        let palette = blocks
            .child("Palette")?
            .ok_or_else(|| invalid("Blocks", "missing palette"))?;
        // Palette numbers may have gaps. Number the entries again.
        let mut index = std::collections::BTreeMap::new();
        for (name, field) in &palette.fields {
            let Tag::Int(id) = field.value else {
                return Err(invalid("Blocks", "expected palette index"));
            };
            let name =
                str::from_utf8(name).map_err(|_| invalid("Blocks", "invalid palette name"))?;
            index.insert(id, out.palette.len() as u32);
            out.palette.push(name.to_owned());
        }
        let Some(Tag::Bytes(data)) = blocks.get("Data") else {
            return Err(invalid("Blocks", "missing byte array"));
        };
        let mut data = *data;
        while !data.is_empty() {
            let id = varint(&mut data)
                .and_then(|id| index.get(&id))
                .ok_or_else(|| invalid("Blocks.Data", "invalid palette reference"))?;
            out.blocks.push(*id);
        }
        for entry in blocks.list("BlockEntities", 10)? {
            let entry = entry.compound("BlockEntities")?;
            let id = entry
                .text("Id")?
                .ok_or_else(|| invalid("BlockEntities.Id", "missing identifier"))?;
            let Some(Tag::Ints(position)) = entry.get("Pos") else {
                return Err(invalid("BlockEntities.Pos", "missing position"));
            };
            let [x, y, z] = position.as_chunks::<4>().0 else {
                return Err(invalid("BlockEntities.Pos", "expected three integers"));
            };
            let mut place = [0; 3];
            for (to, from) in place.iter_mut().zip([x, y, z]) {
                *to = u16::try_from(i32::from_be_bytes(*from))
                    .map_err(|_| invalid("BlockEntities.Pos", "outside schematic"))?;
            }
            out.block_entities.push(BlockEntity {
                position: place,
                nbt: self.compound(
                    id,
                    entry.child("Data")?,
                    &["x", "y", "z", "allow_op_features"],
                ),
            });
        }
        Ok(())
    }

    fn entity(&self, entry: &Compound<'_>, out: &mut Contents) -> Result<()> {
        let id = entry
            .text("Id")?
            .ok_or_else(|| invalid("Entities.Id", "missing identifier"))?;
        if !DISPLAYS.contains(&id) {
            out.other_entities.push(id.to_owned());
            return Ok(());
        }
        let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = entry.list("Pos", 6)? else {
            return Err(invalid("Entities.Pos", "expected three doubles"));
        };
        let data = entry.child("Data")?;
        let rotation = match data.map(|data| data.list("Rotation", 5)).transpose()? {
            None | Some([]) => [0.0; 2],
            Some([Tag::Float(yaw), Tag::Float(pitch)]) if yaw.is_finite() && pitch.is_finite() => {
                [*yaw, *pitch]
            }
            Some(_) => return Err(invalid("Entities.Data.Rotation", "expected two floats")),
        };
        if let Some(data) = data {
            for passenger in data.list("Passengers", 10)? {
                let id = passenger.compound("Entities.Data.Passengers")?.text("id")?;
                out.other_entities.push(id.unwrap_or_default().to_owned());
            }
        }
        out.displays.push(Display {
            position: [*x, *y, *z],
            rotation,
            nbt: self.compound(id, data, &["Pos", "Rotation", "UUID", "Passengers"]),
            transformed: data.is_some_and(|data| data.get("transformation").is_some()),
        });
        Ok(())
    }

    /// Copy a compound with another `id` and without some fields. Fields are
    /// in name order, so equal data gives equal bytes.
    fn compound(&self, id: &str, data: Option<&Compound<'_>>, without: &[&str]) -> Vec<u8> {
        let mut out = vec![10, 8, 0, 2, b'i', b'd'];
        // The parser read the identifier with a 16-bit length.
        out.extend((id.len() as u16).to_be_bytes());
        out.extend(id.as_bytes());
        for (name, field) in data.iter().flat_map(|data| &data.fields) {
            if *name == b"id" || without.iter().any(|w| w.as_bytes() == *name) {
                continue;
            }
            out.push(match &field.value {
                // The parser keeps both widths as one value.
                Tag::Integral(_) if field.span.len() == 1 => 1,
                Tag::Integral(_) => 4,
                Tag::Short(_) => 2,
                Tag::Int(_) => 3,
                Tag::Float(_) => 5,
                Tag::Double(_) => 6,
                Tag::Bytes(_) => 7,
                Tag::Text(_) => 8,
                Tag::List(..) => 9,
                Tag::Compound(_) => 10,
                Tag::Ints(_) => 11,
                Tag::Longs(_) => 12,
            });
            out.extend((name.len() as u16).to_be_bytes());
            out.extend(*name);
            out.extend(&self.nbt()[field.span.clone()]);
        }
        out.push(0);
        out
    }
}

fn varint(bytes: &mut &[u8]) -> Option<i32> {
    let mut n = 0_u32;
    for shift in (0..=28).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        n |= u32::from(byte & 127) << shift;
        if byte & 128 == 0 {
            return i32::try_from(n).ok();
        }
    }
    None
}
