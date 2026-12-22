//! A world in memory for tests, with a registry small enough to draw.

use std::{
    cell::Cell as Counter,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use uuid::Uuid;

use super::{
    AIR, Cell, Changes, Display, DisplayChange, Extra, Pos, Selection, States, Transform, View,
};

pub(crate) const STONE: u16 = 1;
pub(crate) const DIRT: u16 = 2;
pub(crate) const CHEST: u16 = 3;
/// Stairs facing north, followed by east, south and west.
pub(crate) const STAIRS: u16 = 10;
/// The carrier of a custom block.
pub(crate) const CUSTOM: u16 = 20;

pub(crate) struct Registry;

impl States for Registry {
    fn block(&self, state: u16) -> Option<u16> {
        match state {
            AIR | STONE | DIRT | CHEST | CUSTOM => Some(state),
            10..=13 => Some(STAIRS),
            _ => None,
        }
    }

    fn oriented(&self, state: u16, transform: Transform) -> Option<u16> {
        self.block(state)?;
        if !(10..=13).contains(&state) {
            return Some(state);
        }
        let mut facing = state - STAIRS;
        if transform.is_mirrored() && facing % 2 == 1 {
            facing = 4 - facing;
        }
        Some(STAIRS + (facing + u16::from(transform.turns())) % 4)
    }

    fn canonical(&self, state: u16, extra: &Extra) -> Option<Extra> {
        // Only the chest has a block entity.
        (extra.entity.is_none() || state == CHEST).then(|| extra.clone())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Grid {
    cells: HashMap<Pos, Cell>,
    displays: BTreeMap<Uuid, Display>,
    /// Everything is loaded unless a part is named.
    pub(crate) loaded: Option<Selection>,
    /// Cells read so far.
    pub(crate) reads: Counter<usize>,
    /// Blocks and displays written so far.
    pub(crate) writes: usize,
}

impl PartialEq for Grid {
    fn eq(&self, other: &Self) -> bool {
        self.cells == other.cells && self.displays == other.displays
    }
}

impl std::fmt::Debug for Grid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut cells: Vec<_> = self.cells.iter().collect();
        cells.sort_unstable_by_key(|(pos, _)| **pos);
        f.debug_struct("Grid")
            .field("cells", &cells)
            .field("displays", &self.displays)
            .finish()
    }
}

impl View for Grid {
    fn cell(&self, pos: Pos) -> Option<Cell> {
        self.reads.set(self.reads.get() + 1);
        if self.loaded.is_some_and(|loaded| !loaded.contains(pos)) {
            return None;
        }
        Some(self.cells.get(&pos).cloned().unwrap_or_default())
    }

    fn displays(&self, area: &Selection) -> Vec<Display> {
        self.displays
            .values()
            .filter(|display| area.contains_point(display.position))
            .cloned()
            .collect()
    }

    fn same(&self, now: &Cell, recorded: &Cell) -> bool {
        settled(now) == settled(recorded)
    }
}

/// Contents without what follows a `|`, which stands for a ticking counter.
fn settled(cell: &Cell) -> (u16, Option<&[u8]>, Option<&str>) {
    let extra = cell.extra.as_deref();
    let entity = extra.and_then(|extra| extra.entity.as_deref());
    let custom = extra.and_then(|extra| extra.custom.as_deref());
    let entity = entity.and_then(|bytes| bytes.split(|byte| *byte == b'|').next());
    (cell.state, entity, custom)
}

impl Grid {
    pub(crate) fn set(&mut self, pos: Pos, cell: Cell) {
        if cell == Cell::default() {
            self.cells.remove(&pos);
        } else {
            self.cells.insert(pos, cell);
        }
    }

    pub(crate) fn fill(&mut self, a: Pos, b: Pos, state: u16) {
        for pos in Selection::new(a, b).positions() {
            self.set(pos, Cell::plain(state));
        }
    }

    pub(crate) fn add(&mut self, display: Display) {
        self.displays.insert(display.id, display);
    }

    pub(crate) fn all_cells(&self) -> impl Iterator<Item = &Cell> {
        self.cells.values()
    }

    pub(crate) fn all_displays(&self) -> Vec<&Display> {
        self.displays.values().collect()
    }

    /// Write one block if it is what the edit expects.
    pub(crate) fn write(&mut self, pos: Pos, old: &Cell, new: &Cell) -> bool {
        let now = self.cells.get(&pos).cloned().unwrap_or_default();
        if settled(&now) != settled(old) {
            return false;
        }
        self.set(pos, new.clone());
        self.writes += 1;
        true
    }

    /// Write everything, asserting that nothing was in the way.
    pub(crate) fn apply(&mut self, changes: &Changes) {
        for change in &changes.blocks {
            assert!(
                self.write(change.pos, &change.old, &change.new),
                "unexpected content at {:?}",
                change.pos
            );
        }
        for change in &changes.displays {
            self.write_display(change);
        }
    }

    pub(crate) fn write_display(&mut self, change: &DisplayChange) {
        self.writes += 1;
        match change {
            DisplayChange::Added(display) => {
                assert!(
                    self.displays.insert(display.id, display.clone()).is_none(),
                    "duplicated display"
                );
            }
            DisplayChange::Removed(display) => {
                assert!(
                    self.displays.remove(&display.id).is_some(),
                    "display already gone"
                );
            }
        }
    }

    /// Draw one layer, north at the top: a string per Z, a character per X.
    pub(crate) fn layer(&self, y: i32, [x0, x1]: [i32; 2], [z0, z1]: [i32; 2]) -> Vec<String> {
        (z0..=z1)
            .map(|z| {
                (x0..=x1)
                    .map(
                        |x| match self.cells.get(&[x, y, z]).map_or(AIR, |c| c.state) {
                            AIR => '.',
                            STONE => '#',
                            DIRT => 'd',
                            CHEST => 'C',
                            CUSTOM => '@',
                            10 => '^',
                            11 => '>',
                            12 => 'v',
                            13 => '<',
                            _ => '?',
                        },
                    )
                    .collect()
            })
            .collect()
    }
}

/// A chest whose contents are these bytes.
pub(crate) fn chest(contents: &[u8]) -> Cell {
    Cell::with_entity(CHEST, contents.to_vec())
}

/// A custom block with this logical state.
pub(crate) fn custom(logical: &str) -> Cell {
    Cell::new(
        CUSTOM,
        Extra {
            entity: None,
            custom: Some(logical.into()),
        },
    )
}

pub(crate) fn display(id: u128, position: [f64; 3], yaw: f32) -> Display {
    Display {
        id: Uuid::from_u128(id),
        position,
        yaw,
        pitch: 12.0,
        data: Arc::from(&b"item"[..]),
        mirrors: true,
        stacked: false,
    }
}
