use std::collections::BTreeSet;

use super::{AIR, Cell, EditError, Pos, Selection, States};

const MAX_DEPTH: usize = 16;

/// Which of the affected blocks an edit may change. It looks at the content
/// before the edit.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Mask {
    /// Every block.
    #[default]
    Any,
    /// Blocks of these kinds, in any state. An empty set matches nothing.
    Blocks(BTreeSet<u16>),
    /// Exactly these states. An empty set matches nothing.
    States(BTreeSet<u16>),
    /// Only air.
    Air,
    /// Only inside this selection, such as the builder's own while pasting.
    Inside(Selection),
    /// Only inside this shape around a block, such as the tip of a brush.
    Near {
        /// The middle.
        center: Pos,
        /// Distance from the middle of `center` to the last block's middle.
        /// Half a block more counts too, which makes small shapes round.
        radius: u32,
        /// Ignore the height: a vertical column instead of a ball.
        column: bool,
    },
    /// Everything the inner mask does not match.
    Not(Box<Mask>),
    /// Blocks that match every inner mask.
    All(Vec<Mask>),
}

impl Mask {
    /// Negate this mask.
    pub fn inverted(self) -> Self {
        Self::Not(Box::new(self))
    }

    /// Refuse a mask nested more than 16 levels deep, counting itself. The
    /// check never walks further than that.
    pub fn check(&self) -> Result<(), EditError> {
        self.depth_within(MAX_DEPTH)
            .then_some(())
            .ok_or(EditError::MaskDepth)
    }

    fn depth_within(&self, left: usize) -> bool {
        let Some(left) = left.checked_sub(1) else {
            return false;
        };
        match self {
            Self::Not(inner) => inner.depth_within(left),
            Self::All(inner) => inner.iter().all(|mask| mask.depth_within(left)),
            _ => true,
        }
    }

    /// Whether the edit may change this block.
    pub fn matches(&self, states: &dyn States, pos: Pos, cell: &Cell) -> bool {
        match self {
            Self::Any => true,
            Self::Blocks(set) => states
                .block(cell.state)
                .is_some_and(|block| set.contains(&block)),
            Self::States(set) => set.contains(&cell.state),
            Self::Air => cell.state == AIR,
            Self::Inside(selection) => selection.contains(pos),
            Self::Near {
                center,
                radius,
                column,
            } => {
                let square: i128 = (0..3)
                    .filter(|axis| *axis != 1 || !column)
                    .map(|axis| (i128::from(pos[axis]) - i128::from(center[axis])).pow(2))
                    .sum();
                // (radius + 1/2)² without a fraction, rounded down.
                let radius = i128::from(*radius);
                square <= radius * radius + radius
            }
            Self::Not(inner) => !inner.matches(states, pos, cell),
            Self::All(inner) => inner.iter().all(|mask| mask.matches(states, pos, cell)),
        }
    }
}
