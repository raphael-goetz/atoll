use std::sync::Arc;

use atoll_world::chunk::schematic::Schematic;
use uuid::Uuid;

use super::{Cell, Clipboard, Display, EditError, Omitted};

/// Look up a complete block-state string in the block registry.
pub type Resolve<'a> = dyn Fn(&str) -> Option<u16> + 'a;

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
            *cell = Cell::with_entity(cell.state, entity.nbt);
        }
    }
    let displays = contents
        .displays
        .into_iter()
        .enumerate()
        .map(|(index, display)| {
            if !(0..3).all(|i| (0.0..f64::from(size[i])).contains(&display.position[i])) {
                return Err(EditError::Schematic("a display lies outside".into()));
            }
            Ok(Display {
                // Only tells the displays of one paste apart: every paste
                // derives new UUIDs from it.
                id: Uuid::from_u128(index as u128),
                position: display.position,
                yaw: display.rotation[0].rem_euclid(360.0),
                pitch: display.rotation[1],
                data: Arc::from(display.nbt),
                mirrors: !display.transformed,
                stacked: false,
            })
        })
        .collect::<Result<_, _>>()?;
    let clipboard = Clipboard::new(size, schematic.offset(), cells, displays)?;
    Ok(clipboard.with_omitted(omitted))
}
