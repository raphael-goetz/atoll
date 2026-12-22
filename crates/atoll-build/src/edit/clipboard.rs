use std::collections::HashMap;

use super::{
    Cell, Display, EditError, MAX_EDIT_BLOCKS, Mask, Pos, Selection, States, Transform, View,
};

/// Copied blocks and displays, kept apart from any world.
#[derive(Clone, Debug, PartialEq)]
pub struct Clipboard {
    size: [u32; 3],
    offset: Pos,
    cells: Vec<Option<Cell>>,
    displays: Vec<Display>,
}

impl Clipboard {
    /// Build a clipboard. `cells` are ordered by Y, then Z, then X; `None` is
    /// a hole that a paste leaves alone. `offset` places the lowest corner
    /// relative to the paste origin.
    pub fn new(
        size: [u32; 3],
        offset: Pos,
        cells: Vec<Option<Cell>>,
        displays: Vec<Display>,
    ) -> Result<Self, EditError> {
        let volume = Selection::sized([0; 3], size)?.volume();
        if volume > MAX_EDIT_BLOCKS {
            return Err(EditError::TooManyBlocks {
                limit: MAX_EDIT_BLOCKS,
            });
        }
        let finite = displays.iter().all(|display| {
            display.position.iter().all(|n| n.is_finite())
                && display.yaw.is_finite()
                && display.pitch.is_finite()
        });
        if cells.len() as u64 != volume || !finite {
            return Err(EditError::Clipboard);
        }
        Ok(Self {
            size,
            offset,
            cells,
            displays,
        })
    }

    /// Extents.
    pub fn size(&self) -> [u32; 3] {
        self.size
    }

    /// Lowest corner relative to the paste origin.
    pub fn offset(&self) -> Pos {
        self.offset
    }

    /// Displays, relative to the lowest corner.
    pub fn displays(&self) -> &[Display] {
        &self.displays
    }

    /// A copied block, or `None` for a hole and outside.
    pub fn get(&self, [x, y, z]: [u32; 3]) -> Option<&Cell> {
        let [w, h, l] = self.size;
        if x >= w || y >= h || z >= l {
            return None;
        }
        let [x, y, z, w, l] = [x, y, z, w, l].map(|n| n as usize);
        self.cells.get((y * l + z) * w + x)?.as_ref()
    }

    /// Where a paste at `origin` puts this clipboard.
    pub fn area(&self, origin: Pos) -> Result<Selection, EditError> {
        let mut min = origin;
        for (n, by) in min.iter_mut().zip(self.offset) {
            *n = n.checked_add(by).ok_or(EditError::OutOfWorld)?;
        }
        Selection::sized(min, self.size)
    }

    /// Turn and mirror about the paste origin, blocks and displays with it.
    pub fn oriented(&self, states: &dyn States, by: Transform) -> Result<Self, EditError> {
        let area = self.area([0; 3])?;
        let corner = |pos| by.block(pos).ok_or(EditError::OutOfWorld);
        let target = Selection::new(corner(area.min())?, corner(area.max())?);
        let min = target.min();
        let [w, h, l] = self.size;
        let size = if by.turns() % 2 == 1 {
            [l, h, w]
        } else {
            self.size
        };
        let mut known = HashMap::new();
        let mut cells = vec![None; self.cells.len()];
        for (index, cell) in self.cells.iter().enumerate() {
            let Some(cell) = cell else { continue };
            let state = match known.get(&cell.state) {
                Some(&state) => state,
                None => {
                    states
                        .block(cell.state)
                        .ok_or(EditError::UnknownState(cell.state))?;
                    let state = states
                        .oriented(cell.state, by)
                        .ok_or(EditError::Orientation)?;
                    known.insert(cell.state, state);
                    state
                }
            };
            let mut turned = canonical(
                states,
                &Cell {
                    state,
                    extra: cell.extra.clone(),
                },
            )?;
            if by != Transform::IDENTITY
                && let Some(custom) = cell.extra.as_ref().and_then(|e| e.custom.as_ref())
            {
                // A custom block's carrier is no picture of its direction, so
                // the carrier stays. Its own direction is content we cannot
                // read here: refuse it instead of pasting it wrong.
                if ["\"facing\"", "\"axis\"", "\"rotation\""]
                    .iter()
                    .any(|key| custom.contains(key))
                {
                    return Err(EditError::Orientation);
                }
                turned.state = cell.state;
            }
            let index = index as u32;
            let local = [index % w, index / (w * l), index / w % l];
            let pos = corner(std::array::from_fn(|i| {
                area.min()[i].wrapping_add_unsigned(local[i])
            }))?;
            let [x, y, z]: [usize; 3] =
                std::array::from_fn(|i| pos[i].wrapping_sub(min[i]) as u32 as usize);
            cells[(y * size[2] as usize + z) * size[0] as usize + x] = Some(turned);
        }
        let mut displays = Vec::with_capacity(self.displays.len());
        for display in &self.displays {
            if by.is_mirrored() && !display.mirrors {
                return Err(EditError::Orientation);
            }
            let display = states
                .canonical_display(display)
                .ok_or(EditError::Orientation)?;
            if by == Transform::IDENTITY {
                displays.push(display);
                continue;
            }
            let about_origin =
                std::array::from_fn(|i| display.position[i] + f64::from(self.offset[i]));
            let point = by.point(about_origin);
            displays.push(Display {
                position: std::array::from_fn(|i| point[i] - f64::from(min[i])),
                yaw: by.yaw(display.yaw),
                ..display
            });
        }
        Self::new(size, min, cells, displays)
    }

    pub(super) fn bytes(&self) -> u64 {
        let cells: u64 = self.cells.iter().flatten().map(Cell::bytes).sum();
        let displays: u64 = self.displays.iter().map(|d| d.data.len() as u64).sum();
        cells
            + displays
            + (self.cells.len() * size_of::<Option<Cell>>()) as u64
            + (self.displays.len() * size_of::<Display>()) as u64
    }
}

/// Check a block and bring its data into the form the world gives back.
pub(super) fn canonical(states: &dyn States, cell: &Cell) -> Result<Cell, EditError> {
    states
        .block(cell.state)
        .ok_or(EditError::UnknownState(cell.state))?;
    let extra = cell.extra.as_deref().cloned().unwrap_or_default();
    let known = states
        .canonical(cell.state, &extra)
        .ok_or(EditError::BlockEntity)?;
    // Keep sharing data that is canonical already.
    if known == extra {
        return Ok(cell.clone());
    }
    Ok(Cell::new(cell.state, known))
}

/// Copy the selected blocks that match the mask, and every display in the
/// selection. `origin` becomes the paste origin. `memory` bounds the result.
pub fn copy(
    view: &dyn View,
    states: &dyn States,
    selection: &Selection,
    mask: &Mask,
    origin: Pos,
    memory: u64,
) -> Result<Clipboard, EditError> {
    mask.check()?;
    let too_large = EditError::TooMuchMemory { limit: memory };
    if selection.volume() > MAX_EDIT_BLOCKS {
        return Err(EditError::TooManyBlocks {
            limit: MAX_EDIT_BLOCKS,
        });
    }
    let volume = selection.volume() as usize;
    let mut used = (volume * size_of::<Option<Cell>>()) as u64;
    if used > memory {
        return Err(too_large);
    }
    let (min, size) = (selection.min(), selection.size().map(|n| n as u32));
    let mut offset = min;
    for (n, from) in offset.iter_mut().zip(origin) {
        *n = n.checked_sub(from).ok_or(EditError::OutOfWorld)?;
    }
    let mut cells = vec![None; volume];
    for pos in selection.positions() {
        let cell = view.cell(pos).ok_or(EditError::Unloaded)?;
        if !mask.matches(states, pos, &cell) {
            continue;
        }
        used += cell.bytes();
        if used > memory {
            return Err(too_large);
        }
        let [x, y, z]: [usize; 3] = std::array::from_fn(|i| pos[i].wrapping_sub(min[i]) as usize);
        cells[(y * size[2] as usize + z) * size[0] as usize + x] = Some(cell);
    }
    let mut displays = view.displays(selection);
    displays.sort_unstable_by_key(|display| display.id);
    for display in &mut displays {
        display.position = std::array::from_fn(|i| display.position[i] - f64::from(min[i]));
        used += (size_of::<Display>() + display.data.len()) as u64;
    }
    if used > memory {
        return Err(too_large);
    }
    Clipboard::new(size, offset, cells, displays)
}
