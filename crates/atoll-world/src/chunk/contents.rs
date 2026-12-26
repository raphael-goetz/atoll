//! What a validated schematic holds, as values. [`Schematic`] keeps the
//! document's bytes for interchange; an editor needs its blocks, block
//! entities and displays instead.

use super::{
    Compound, Result, Tag, invalid,
    nbt::{self, Field},
    schematic::Schematic,
};

/// Entities a build tool can place, turn and take back.
const DISPLAYS: [&str; 3] = [
    "minecraft:block_display",
    "minecraft:item_display",
    "minecraft:text_display",
];

/// Block entities that spawn whatever entity their data describes.
const SPAWNERS: [&str; 2] = ["mob_spawner", "trial_spawner"];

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
    /// outside must not grant it. For the same reason a spawner keeps only the
    /// types of its mobs: the data of one could be a cart with a command.
    pub nbt: Vec<u8>,
    /// Whether a spawner lost data of its mobs.
    pub reduced: bool,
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
            let data = entry.child("Data")?;
            let without = ["x", "y", "z", "allow_op_features"];
            let mut reduced = false;
            let nbt = if SPAWNERS.contains(&id.strip_prefix("minecraft:").unwrap_or(id)) {
                self.compound(id, data, &without, Some(&mut reduced))
            } else {
                self.compound(id, data, &without, None)
            };
            out.block_entities.push(BlockEntity {
                position: place,
                nbt,
                reduced,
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
            nbt: self.compound(id, data, &["Pos", "Rotation", "UUID", "Passengers"], None),
            transformed: data.is_some_and(|data| data.get("transformation").is_some()),
        });
        Ok(())
    }

    /// Copy a compound with another `id` and without some fields. Fields are
    /// in name order, so equal data gives equal bytes. For a spawner,
    /// `reduced` is set if its mobs lost data.
    fn compound(
        &self,
        id: &str,
        data: Option<&Compound<'_>>,
        without: &[&str],
        mut reduced: Option<&mut bool>,
    ) -> Vec<u8> {
        let mut out = vec![10];
        text(&mut out, b"id", id.as_bytes());
        for (name, field) in data.iter().flat_map(|data| &data.fields) {
            if *name == b"id" || without.iter().any(|w| w.as_bytes() == *name) {
                continue;
            }
            match reduced.as_deref_mut() {
                Some(reduced) => self.spawner_field(name, field, &mut out, reduced),
                None => self.field(name, field, &mut out),
            }
        }
        out.push(0);
        out
    }

    /// Copy a field as it is.
    fn field(&self, name: &[u8], field: &Field<'_>, out: &mut Vec<u8>) {
        let kind = match &field.value {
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
        };
        head(out, kind, name);
        out.extend(&self.nbt()[field.span.clone()]);
    }

    /// Copy a field of a spawner. What it spawns next and what it may spawn
    /// stand at the top, in a trial spawner's two configurations or in its
    /// saved progress, so look into every compound.
    fn spawner_field(&self, name: &[u8], field: &Field<'_>, out: &mut Vec<u8>, reduced: &mut bool) {
        match (name, &field.value) {
            (b"SpawnData" | b"spawn_data", Tag::Compound(spawn)) => {
                head(out, 10, name);
                self.spawn(spawn, out, reduced);
            }
            (b"SpawnPotentials" | b"spawn_potentials", Tag::List(10, entries)) => {
                head(out, 9, name);
                out.push(10);
                // The parser read the length as a 32-bit number.
                out.extend((entries.len() as u32).to_be_bytes());
                for entry in entries {
                    if let Tag::Compound(entry) = entry {
                        // Older data puts the entity right into the entry.
                        let spawn = match entry.get("data") {
                            Some(Tag::Compound(spawn)) => spawn,
                            _ => entry,
                        };
                        head(out, 10, b"data");
                        self.spawn(spawn, out, reduced);
                        if let Some(weight) = entry.fields.get(&b"weight"[..]) {
                            self.field(b"weight", weight, out);
                        }
                    }
                    out.push(0);
                }
            }
            (_, Tag::Compound(inner)) => {
                head(out, 10, name);
                for (name, field) in &inner.fields {
                    self.spawner_field(name, field, out, reduced);
                }
                out.push(0);
            }
            _ => self.field(name, field, out),
        }
    }

    /// Write one spawn entry with nothing of its entity but the `id`.
    fn spawn(&self, spawn: &Compound<'_>, out: &mut Vec<u8>, reduced: &mut bool) {
        const RULES: [&[u8]; 2] = [b"custom_spawn_rules", b"equipment"];
        // Without `entity`, the engine takes the entry itself for the entity.
        let (entity, inline) = match spawn.get("entity") {
            Some(Tag::Compound(entity)) => (entity, false),
            _ => (spawn, true),
        };
        head(out, 10, b"entity");
        if let Some(Tag::Text(id)) = entity.get("id") {
            text(out, b"id", id);
        }
        out.push(0);
        for name in RULES {
            if let Some(field) = spawn.fields.get(name) {
                self.field(name, field, out);
            }
        }
        out.push(0);
        *reduced |= entity.fields.keys().any(|name| {
            *name != b"id" && !(inline && (RULES.contains(name) || *name == b"weight"))
        });
    }
}

/// Find a text field of an unnamed compound: where the whole field starts and
/// ends, and its value. `None` if it is missing or the data is damaged.
pub fn text_field<'a>(data: &'a [u8], name: &str) -> Option<(usize, usize, &'a str)> {
    let compound = nbt::document(data, false).ok()?;
    let field = compound.fields.get(name.as_bytes())?;
    let Tag::Text(value) = &field.value else {
        return None;
    };
    // The type, the length of the name and the name come before the value.
    let start = field.span.start.checked_sub(name.len() + 3)?;
    Some((start, field.span.end, str::from_utf8(value).ok()?))
}

fn head(out: &mut Vec<u8>, kind: u8, name: &[u8]) {
    out.push(kind);
    // The parser read names and strings with a 16-bit length.
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name);
}

fn text(out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    head(out, 8, name);
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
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
