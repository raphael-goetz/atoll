use std::sync::Arc;

use uuid::Uuid;

use super::{
    Cell, Change, Changes, Clipboard, Conflict, Display, DisplayChange, EditError, Mask, Omitted,
    Pattern, Pos, Selection, States, Transform, View, mix, transform::shift,
};

/// What to do with the selected blocks. Copying changes nothing and is
/// [`super::copy`]. A cut clears only what was copied.
#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    /// Write a pattern into every block of the selection.
    Fill(Pattern),
    /// Write a pattern into the blocks that match a mask of their own.
    Replace {
        /// Blocks to replace.
        from: Mask,
        /// What replaces them.
        to: Pattern,
    },
    /// Write a pattern into the six faces of the selection.
    Outline(Pattern),
    /// Write a pattern (usually air) into everything but the outermost layers.
    Hollow {
        /// Layers that stay, at least one.
        walls: u32,
        /// What replaces the inside.
        inside: Pattern,
    },
    /// Remove the blocks and displays of the selection.
    Clear,
    /// Clear the selection against the contents of its original copy.
    Cut(Arc<Clipboard>),
    /// Write a clipboard. The selection does not restrict it; use
    /// [`Mask::Inside`] for that.
    Paste {
        /// Copied blocks and displays.
        clipboard: Arc<Clipboard>,
        /// Where the clipboard's origin goes.
        origin: Pos,
        /// Turn and mirror about the origin.
        transform: Transform,
        /// Also write the clipboard's air.
        air: bool,
    },
}

impl Operation {
    /// One word for logs and records.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Fill(_) => "fill",
            Self::Replace { .. } => "replace",
            Self::Outline(_) => "outline",
            Self::Hollow { .. } => "hollow",
            Self::Clear | Self::Cut(_) => "clear",
            Self::Paste { .. } => "paste",
        }
    }
}

/// An operation with its blocks checked and its clipboard turned.
pub(super) struct Ready {
    pub(super) area: Selection,
    kind: Kind,
}

enum Kind {
    Write { from: Mask, to: Pattern, part: Part },
    Clear,
    Cut(Arc<Clipboard>),
    Paste { clipboard: Clipboard, air: bool },
}

enum Part {
    Whole,
    Faces,
    Within(Option<Selection>),
}

impl Operation {
    /// Bytes the operation itself keeps alive.
    pub(super) fn bytes(&self) -> u64 {
        let pattern = |pattern: &Pattern| match pattern {
            Pattern::Repeat { clipboard, .. } => clipboard.bytes(),
            _ => 0,
        };
        match self {
            Self::Fill(to) | Self::Outline(to) => pattern(to),
            Self::Replace { to, .. } => pattern(to),
            Self::Hollow { inside, .. } => pattern(inside),
            Self::Clear => 0,
            Self::Cut(source) => source.bytes(),
            // The original and the turned copy.
            Self::Paste { clipboard, .. } => clipboard.bytes().saturating_mul(2),
        }
    }

    /// What its clipboard lacks of its source.
    pub(super) fn omitted(&self) -> Omitted {
        match self {
            Self::Paste { clipboard, .. }
            | Self::Fill(Pattern::Repeat { clipboard, .. })
            | Self::Outline(Pattern::Repeat { clipboard, .. })
            | Self::Replace {
                to: Pattern::Repeat { clipboard, .. },
                ..
            }
            | Self::Hollow {
                inside: Pattern::Repeat { clipboard, .. },
                ..
            } => clipboard.omitted().clone(),
            _ => Omitted::default(),
        }
    }

    /// Volume the operation can reach, before turning a clipboard for real.
    pub(super) fn area(&self, selection: &Selection) -> Result<Selection, EditError> {
        let Self::Paste {
            clipboard,
            origin,
            transform,
            ..
        } = self
        else {
            return Ok(*selection);
        };
        let local = clipboard.area([0; 3])?;
        let corner = |pos: Pos| {
            let mut pos = transform.block(pos).ok_or(EditError::OutOfWorld)?;
            for (n, by) in pos.iter_mut().zip(origin) {
                *n = n.checked_add(*by).ok_or(EditError::OutOfWorld)?;
            }
            Ok::<_, EditError>(pos)
        };
        Ok(Selection::new(corner(local.min())?, corner(local.max())?))
    }

    pub(super) fn ready(
        &self,
        states: &dyn States,
        selection: &Selection,
    ) -> Result<Ready, EditError> {
        let write = |from: &Mask, to: &Pattern, part| {
            from.check()?;
            Ok::<_, EditError>(Kind::Write {
                from: from.clone(),
                to: to.checked(states)?,
                part,
            })
        };
        let area = self.area(selection)?;
        let kind = match self {
            Self::Fill(to) => write(&Mask::Any, to, Part::Whole)?,
            Self::Replace { from, to } => write(from, to, Part::Whole)?,
            Self::Outline(to) => write(&Mask::Any, to, Part::Faces)?,
            Self::Hollow { walls, inside } => {
                let inner = selection.shrunk((*walls).max(1));
                write(&Mask::Any, inside, Part::Within(inner))?
            }
            Self::Clear => Kind::Clear,
            Self::Cut(source) => {
                if source.size().map(u64::from) != area.size() {
                    return Err(EditError::Clipboard);
                }
                Kind::Cut(source.clone())
            }
            Self::Paste {
                clipboard,
                transform,
                air,
                ..
            } => Kind::Paste {
                clipboard: clipboard.oriented(states, *transform)?,
                air: *air,
            },
        };
        Ok(Ready { area, kind })
    }
}

impl Ready {
    /// Content for one block, or `None` to leave it alone.
    fn target(&self, states: &dyn States, seed: u64, pos: Pos, old: &Cell) -> Option<Cell> {
        match &self.kind {
            Kind::Write { from, to, part } => {
                let selected = match part {
                    Part::Whole => true,
                    Part::Faces => self.area.on_face(pos),
                    Part::Within(inside) => inside.is_some_and(|inside| inside.contains(pos)),
                };
                (selected && from.matches(states, pos, old))
                    .then(|| to.pick(seed, pos).cloned())
                    .flatten()
            }
            Kind::Clear | Kind::Cut(_) => Some(Cell::default()),
            Kind::Paste { clipboard, air } => {
                let min = self.area.min();
                let local = std::array::from_fn(|i| pos[i].wrapping_sub(min[i]) as u32);
                clipboard
                    .get(local)
                    .filter(|cell| *air || **cell != Cell::default())
                    .cloned()
            }
        }
    }

    /// Compute every change, and list the displays that stay because they
    /// carry or ride something. `memory` bounds what the result may hold; the
    /// caller has already bounded the volume.
    pub(super) fn changes(
        &self,
        view: &dyn View,
        states: &dyn States,
        mask: &Mask,
        seed: u64,
        salt: u64,
        memory: u64,
    ) -> Result<(Changes, Vec<Conflict>), EditError> {
        let too_large = || EditError::TooMuchMemory { limit: memory };
        let mut used = 0_u64;
        let mut changes = Changes::default();
        let mut left = Vec::new();
        for pos in self.area.positions() {
            // Direct writes do not advance the bulk revision. The writer
            // must compare against the copy, even if the world changed since.
            let old = if let Kind::Cut(source) = &self.kind {
                let local = std::array::from_fn(|i| pos[i].abs_diff(self.area.min()[i]));
                let Some(cell) = source.get(local) else {
                    continue;
                };
                cell.clone()
            } else {
                view.cell(pos).ok_or(EditError::Unloaded)?
            };
            if !mask.matches(states, pos, &old) {
                continue;
            }
            let Some(new) = self.target(states, seed, pos, &old) else {
                continue;
            };
            if new == old {
                continue;
            }
            // New data is shared between positions, old data is not. Counting
            // both can only overestimate.
            used += size_of::<Change>() as u64 + old.bytes() + new.bytes();
            if used > memory {
                return Err(too_large());
            }
            changes.blocks.push(Change { pos, old, new });
        }
        match &self.kind {
            Kind::Write { .. } => {}
            Kind::Clear => {
                let mut displays = view.displays(&self.area);
                displays.sort_unstable_by_key(|display| display.id);
                let (stacked, single): (Vec<_>, Vec<_>) =
                    displays.into_iter().partition(|display| display.stacked);
                left.extend(stacked.iter().map(|display| Conflict::Display(display.id)));
                changes.displays = single.into_iter().map(DisplayChange::Removed).collect();
            }
            Kind::Cut(source) => {
                for display in source.displays() {
                    let mut old = display.clone();
                    old.position = std::array::from_fn(|i| {
                        display.position[i] + f64::from(self.area.min()[i])
                    });
                    if old.stacked || !self.area.contains_point(old.position) {
                        return Err(EditError::Clipboard);
                    }
                    changes.displays.push(DisplayChange::Removed(old));
                }
                left.extend(
                    source
                        .omitted()
                        .stacked
                        .iter()
                        .copied()
                        .map(Conflict::Display),
                );
            }
            Kind::Paste { clipboard, .. } => {
                for display in clipboard.displays() {
                    let position = std::array::from_fn(|i| {
                        shift(display.position[i], f64::from(self.area.min()[i]))
                    });
                    if !self.area.contains_point(position) {
                        return Err(EditError::Clipboard);
                    }
                    // Inside the area, so inside the coordinate range.
                    let block = position.map(|n| n.floor() as i32);
                    let under = view.cell(block).ok_or(EditError::Unloaded)?;
                    if mask.matches(states, block, &under) {
                        changes.displays.push(DisplayChange::Added(Display {
                            id: copy_id(display.id, position, seed, salt),
                            position,
                            ..display.clone()
                        }));
                    }
                }
            }
        }
        used += changes
            .displays
            .iter()
            .map(DisplayChange::bytes)
            .sum::<u64>();
        if used > memory {
            return Err(too_large());
        }
        Ok((changes, left))
    }
}

/// A new UUID for a copy. The same plan on the same revision gives the same
/// one, any other plan another.
fn copy_id(source: Uuid, position: [f64; 3], seed: u64, salt: u64) -> Uuid {
    let (high, low) = source.as_u64_pair();
    let hash = position
        .into_iter()
        .map(f64::to_bits)
        .chain([high, low, seed])
        .fold(mix(salt), |hash, n| mix(hash ^ n));
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&hash.to_be_bytes());
    bytes[8..].copy_from_slice(&mix(hash).to_be_bytes());
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}
