use std::sync::Arc;

use atoll_world::chunk::schematic::Schematic;
use uuid::Uuid;

use super::{Cell, Clipboard, Display, EditError};

/// Look up a complete block-state string in the block registry.
pub type Resolve<'a> = dyn Fn(&str) -> Option<u16> + 'a;

/// Read a schematic into a clipboard. Its offset, block entities and displays
/// come along; a paste then turns, checks, journals and undoes it like any
/// other clipboard. Also returns the identifiers of entities that are no
/// displays, which are left out.
pub fn clipboard_from_schematic(
    schematic: &Schematic,
    resolve: &Resolve<'_>,
) -> Result<(Clipboard, Vec<String>), EditError> {
    let contents = schematic
        .contents()
        .map_err(|error| EditError::Schematic(error.to_string()))?;
    let states = contents
        .palette
        .iter()
        .map(|name| resolve(name).ok_or_else(|| EditError::UnknownName(name.clone())))
        .collect::<Result<Vec<_>, _>>()?;
    let mut cells = contents
        .blocks
        .into_iter()
        .map(|index| {
            let state = states.get(index as usize).ok_or(EditError::Clipboard)?;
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
        match cells.get_mut((y * l + z) * w + x) {
            Some(Some(cell)) => *cell = Cell::with_entity(cell.state, entity.nbt),
            _ => return Err(EditError::Clipboard),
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
            })
        })
        .collect::<Result<_, _>>()?;
    let clipboard = Clipboard::new(size, schematic.offset(), cells, displays)?;
    Ok((clipboard, contents.other_entities))
}
