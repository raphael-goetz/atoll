use std::sync::Arc;

use super::{Cell, Clipboard, EditError, Pos, States, clipboard, mix};

/// What an edit writes into the blocks it may change.
#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    /// The same block everywhere.
    One(Cell),
    /// A random block per position, by weight.
    Weighted(Vec<(u32, Cell)>),
    /// A clipboard repeated in every direction. Its displays are not repeated,
    /// and positions without a block in it are left alone.
    Repeat {
        /// The tile.
        clipboard: Arc<Clipboard>,
        /// A position its lowest corner falls on.
        anchor: Pos,
    },
}

impl Pattern {
    /// Air everywhere.
    pub fn air() -> Self {
        Self::One(Cell::default())
    }

    /// Check every block and bring its data into the world's form.
    pub(super) fn checked(&self, states: &dyn States) -> Result<Self, EditError> {
        Ok(match self {
            Self::One(cell) => Self::One(clipboard::canonical(states, cell)?),
            Self::Weighted(cells) => {
                if cells.iter().all(|(weight, _)| *weight == 0) {
                    return Err(EditError::EmptyPattern);
                }
                Self::Weighted(
                    cells
                        .iter()
                        .map(|(weight, cell)| Ok((*weight, clipboard::canonical(states, cell)?)))
                        .collect::<Result<_, EditError>>()?,
                )
            }
            Self::Repeat { clipboard, anchor } => Self::Repeat {
                clipboard: Arc::new(clipboard.oriented(states, super::Transform::IDENTITY)?),
                anchor: *anchor,
            },
        })
    }

    /// The block for a position. It depends on nothing but the seed and the
    /// position, so neither batches nor their order can change it.
    pub(super) fn pick(&self, seed: u64, pos: Pos) -> Option<&Cell> {
        match self {
            Self::One(cell) => Some(cell),
            Self::Weighted(cells) => {
                let total: u64 = cells.iter().map(|(weight, _)| u64::from(*weight)).sum();
                let hash = pos
                    .into_iter()
                    .fold(mix(seed), |hash, n| mix(hash ^ u64::from(n as u32)));
                let mut left = hash.checked_rem(total)?;
                for (weight, cell) in cells {
                    match left.checked_sub(u64::from(*weight)) {
                        Some(rest) => left = rest,
                        None => return Some(cell),
                    }
                }
                None
            }
            Self::Repeat { clipboard, anchor } => {
                let size = clipboard.size();
                clipboard.get(std::array::from_fn(|i| {
                    (i64::from(pos[i]) - i64::from(anchor[i])).rem_euclid(i64::from(size[i])) as u32
                }))
            }
        }
    }
}
