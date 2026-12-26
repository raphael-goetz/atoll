use std::sync::Arc;

use atoll_world::chunk::schematic::Schematic;
use uuid::Uuid;

use super::{Cell, Clipboard, Display, EditError, Omitted};

/// Look up a complete block-state string in the block registry.
pub type Resolve<'a> = dyn Fn(&str) -> Option<u16> + 'a;

/// Bring the data of a display into the form the engine reads. `None` if a part
/// of it has no certain meaning.
pub type Translate<'a> = dyn Fn(&[u8]) -> Option<Vec<u8>> + 'a;

/// Blocks whose data acts with the powers of an operator once redstone reaches
/// them.
const OPERATOR_BLOCKS: [&str; 6] = [
    "command_block",
    "chain_command_block",
    "repeating_command_block",
    "structure_block",
    "jigsaw",
    "test_instance_block",
];

/// Read a schematic into a clipboard. Its offset, block entities and displays
/// come along; a paste then turns, checks, journals and undoes it like any
/// other clipboard. What it leaves out is in [`Clipboard::omitted`].
///
/// A file can come from anywhere, so it brings no operator powers.
/// `data_version` is the server's.
pub fn clipboard_from_schematic(
    schematic: &Schematic,
    data_version: i32,
    resolve: &Resolve<'_>,
    translate: &Translate<'_>,
) -> Result<Clipboard, EditError> {
    let contents = schematic
        .contents()
        .map_err(|error| EditError::Schematic(error.to_string()))?;
    let states = contents
        .palette
        .iter()
        .map(|name| resolve(name).ok_or_else(|| EditError::UnknownName(name.clone())))
        .collect::<Result<Vec<_>, _>>()?;
    let operator: Vec<_> = contents
        .palette
        .iter()
        .map(|name| {
            let name = name.split_once('[').map_or(name.as_str(), |(name, _)| name);
            OPERATOR_BLOCKS.contains(&name.strip_prefix("minecraft:").unwrap_or(name))
        })
        .collect();
    let mut omitted = Omitted {
        entities: contents.other_entities,
        data_version: Some(schematic.data_version()).filter(|version| *version != data_version),
        ..Omitted::default()
    };
    let mut cells = contents
        .blocks
        .iter()
        .map(|index| {
            let state = states.get(*index as usize).ok_or(EditError::Clipboard)?;
            Ok(Some(Cell::plain(*state)))
        })
        .collect::<Result<Vec<_>, EditError>>()?;
    let size = schematic.size().map(u32::from);
    if cells.is_empty() {
        // A schematic may hold entities alone. Leave the blocks as they are.
        cells = vec![None; size.into_iter().map(|n| n as usize).product()];
    }
    let [w, _, l] = size.map(|n| n as usize);
    for entity in contents.block_entities {
        let [x, y, z] = entity.position.map(usize::from);
        let at = (y * l + z) * w + x;
        let (Some(Some(cell)), Some(index)) = (cells.get_mut(at), contents.blocks.get(at)) else {
            return Err(EditError::Clipboard);
        };
        if omitted.data_version.is_some() {
            omitted.block_entities += 1;
        } else if operator.get(*index as usize) == Some(&true) {
            omitted.operator_blocks += 1;
        } else {
            omitted.spawners += u64::from(entity.reduced);
            *cell = Cell::with_entity(cell.state, entity.nbt);
        }
    }
    let mut displays = Vec::new();
    for (index, display) in contents.displays.into_iter().enumerate() {
        if !(0..3).all(|i| (0.0..f64::from(size[i])).contains(&display.position[i])) {
            return Err(EditError::Schematic("a display lies outside".into()));
        }
        let data = match omitted.data_version {
            None => translate(&display.nbt),
            Some(_) => None,
        };
        let Some(data) = data else {
            omitted.displays += 1;
            continue;
        };
        displays.push(Display {
            // Only tells the displays of one paste apart: every paste
            // derives new UUIDs from it.
            id: Uuid::from_u128(index as u128),
            position: display.position,
            yaw: display.rotation[0].rem_euclid(360.0),
            pitch: display.rotation[1],
            data: Arc::from(data),
            mirrors: !display.transformed,
            stacked: false,
        });
    }
    let clipboard = Clipboard::new(size, schematic.offset(), cells, displays)?;
    Ok(clipboard.with_omitted(omitted))
}

/// Look up the complete name of a block state.
pub type Name<'a> = dyn Fn(u16) -> Option<String> + 'a;

/// A clipboard as a schematic.
#[derive(Clone, Debug, PartialEq)]
pub struct Exported {
    /// The file, compressed.
    pub bytes: Vec<u8>,
    /// Custom blocks. The file holds only the block that shows them.
    pub custom: u64,
    /// Displays without a form that other programs read. They are left out.
    pub displays: u64,
}

/// Write a clipboard as a Sponge v3 schematic. [`clipboard_from_schematic`]
/// reads it back. A hole becomes air: the format knows none. `translate`
/// brings the data of a display into the form of the game.
pub fn schematic_from_clipboard(
    clipboard: &Clipboard,
    data_version: i32,
    name: &Name<'_>,
    translate: &Translate<'_>,
) -> Result<Exported, EditError> {
    let size = clipboard.size();
    let mut custom = 0;
    let mut palette = std::collections::BTreeMap::new();
    let mut data = Vec::new();
    let mut entities = Vec::new();
    let mut count = 0_u32;
    let [w, h, l] = size;
    for y in 0..h {
        for z in 0..l {
            for x in 0..w {
                let cell = clipboard.get([x, y, z]);
                let state = cell.map_or(super::AIR, |cell| cell.state);
                let next = palette.len() as u32;
                let index = *palette.entry(state).or_insert(next);
                varint(index, &mut data);
                let Some(extra) = cell.and_then(|cell| cell.extra.as_deref()) else {
                    continue;
                };
                custom += u64::from(extra.custom.is_some());
                let Some(nbt) = &extra.entity else { continue };
                let (id, fields) = split(nbt).ok_or(EditError::BlockEntity)?;
                ints(&mut entities, "Pos", [x, y, z].map(|n| n as i32));
                text(&mut entities, "Id", id)?;
                head(&mut entities, 10, "Data");
                entities.extend(fields);
                // Of the data, then of the entry.
                entities.extend([0, 0]);
                count += 1;
            }
        }
    }
    let mut out = vec![10, 0, 0];
    head(&mut out, 10, "Schematic");
    int(&mut out, "Version", 3);
    int(&mut out, "DataVersion", data_version);
    for (key, extent) in [("Width", w), ("Height", h), ("Length", l)] {
        let extent = u16::try_from(extent)
            .map_err(|_| EditError::Schematic("a side is longer than 65,535 blocks".into()))?;
        head(&mut out, 2, key);
        out.extend(extent.to_be_bytes());
    }
    ints(&mut out, "Offset", clipboard.offset());
    head(&mut out, 10, "Blocks");
    head(&mut out, 10, "Palette");
    for (state, index) in palette {
        let name = name(state).ok_or(EditError::UnknownState(state))?;
        int(&mut out, &name, index as i32);
    }
    out.push(0);
    head(&mut out, 7, "Data");
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    list(&mut out, "BlockEntities", count, entities);
    out.push(0);
    let mut displays = Vec::new();
    let mut written = 0;
    let mut omitted = 0;
    for display in clipboard.displays() {
        let Some(nbt) = translate(&display.data) else {
            omitted += 1;
            continue;
        };
        let (id, fields) = split(&nbt).ok_or(EditError::Clipboard)?;
        head(&mut displays, 9, "Pos");
        displays.push(6);
        displays.extend(3_u32.to_be_bytes());
        for n in display.position {
            displays.extend(n.to_be_bytes());
        }
        text(&mut displays, "Id", id)?;
        head(&mut displays, 10, "Data");
        head(&mut displays, 9, "Rotation");
        displays.push(5);
        displays.extend(2_u32.to_be_bytes());
        for n in [display.yaw, display.pitch] {
            displays.extend(n.to_be_bytes());
        }
        displays.extend(fields);
        displays.extend([0, 0]);
        written += 1;
    }
    list(&mut out, "Entities", written, displays);
    // Of the schematic, then of the root.
    out.extend([0, 0]);
    let schematic = Schematic::from_nbt(out, |_| true)
        .map_err(|error| EditError::Schematic(error.to_string()))?;
    Ok(Exported {
        bytes: schematic
            .export()
            .map_err(|error| EditError::Schematic(error.to_string()))?,
        custom,
        displays: omitted,
    })
}

/// The `id` of a nameless compound, and its other fields without the end.
fn split(nbt: &[u8]) -> Option<(&str, Vec<u8>)> {
    let fields = nbt.strip_prefix(&[10])?.strip_suffix(&[0])?;
    let (start, end, id) = atoll_world::chunk::contents::text_field(nbt, "id")?;
    let mut rest = fields.to_vec();
    // The ranges count from the start of the compound, one byte earlier.
    rest.drain(start.checked_sub(1)?..end.checked_sub(1)?);
    Some((id, rest))
}

fn head(out: &mut Vec<u8>, kind: u8, name: &str) {
    out.push(kind);
    // Names here are our own or a block state's, far below the limit.
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
}

fn int(out: &mut Vec<u8>, name: &str, value: i32) {
    head(out, 3, name);
    out.extend(value.to_be_bytes());
}

fn ints(out: &mut Vec<u8>, name: &str, values: [i32; 3]) {
    head(out, 11, name);
    out.extend(3_u32.to_be_bytes());
    for value in values {
        out.extend(value.to_be_bytes());
    }
}

fn text(out: &mut Vec<u8>, name: &str, value: &str) -> Result<(), EditError> {
    head(out, 8, name);
    out.extend(
        u16::try_from(value.len())
            .map_err(|_| EditError::Clipboard)?
            .to_be_bytes(),
    );
    out.extend(value.as_bytes());
    Ok(())
}

fn list(out: &mut Vec<u8>, name: &str, count: u32, entries: Vec<u8>) {
    head(out, 9, name);
    out.push(if count == 0 { 0 } else { 10 });
    out.extend(count.to_be_bytes());
    out.extend(entries);
}

fn varint(mut n: u32, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
