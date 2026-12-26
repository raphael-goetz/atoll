use super::{EditError, Pos};

/// A cuboid of blocks between two corners, both included. It is never empty.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Selection {
    min: Pos,
    max: Pos,
}

impl Selection {
    /// Select between two corners in any order.
    pub fn new(a: Pos, b: Pos) -> Self {
        Self {
            min: std::array::from_fn(|i| a[i].min(b[i])),
            max: std::array::from_fn(|i| a[i].max(b[i])),
        }
    }

    /// The box of this size at a minimum corner. Fails on a zero extent or
    /// outside the coordinate range.
    pub fn sized(min: Pos, size: [u32; 3]) -> Result<Self, EditError> {
        let mut max = min;
        for (end, extent) in max.iter_mut().zip(size) {
            let last = extent.checked_sub(1).ok_or(EditError::Clipboard)?;
            *end = end
                .checked_add_unsigned(last)
                .ok_or(EditError::OutOfWorld)?;
        }
        Ok(Self { min, max })
    }

    /// Lowest corner.
    pub fn min(&self) -> Pos {
        self.min
    }

    /// Highest corner, included.
    pub fn max(&self) -> Pos {
        self.max
    }

    /// Extents.
    pub fn size(&self) -> [u64; 3] {
        std::array::from_fn(|i| (i64::from(self.max[i]) - i64::from(self.min[i]) + 1) as u64)
    }

    /// Number of blocks. Saturates, so a huge selection never looks small.
    pub fn volume(&self) -> u64 {
        self.size().into_iter().fold(1, u64::saturating_mul)
    }

    /// Whether the block is selected.
    pub fn contains(&self, pos: Pos) -> bool {
        (0..3).all(|i| (self.min[i]..=self.max[i]).contains(&pos[i]))
    }

    /// Whether a point lies in the selected blocks.
    pub fn contains_point(&self, point: [f64; 3]) -> bool {
        (0..3)
            .all(|i| point[i] >= f64::from(self.min[i]) && point[i] < f64::from(self.max[i]) + 1.0)
    }

    /// Grow by a number of blocks on every side, within the coordinate range.
    pub fn grown(&self, by: u32) -> Self {
        Self {
            min: self.min.map(|n| n.saturating_sub_unsigned(by)),
            max: self.max.map(|n| n.saturating_add_unsigned(by)),
        }
    }

    /// Move one side outwards, or inwards by a negative number. `axis` is 0
    /// for X, 1 for Y and 2 for Z; `high` names the side with the larger
    /// coordinate. `None` if nothing is left or the coordinates end.
    pub fn stretched(&self, axis: usize, high: bool, by: i32) -> Option<Self> {
        let mut next = *self;
        if high {
            next.max[axis] = next.max[axis].checked_add(by)?;
        } else {
            next.min[axis] = next.min[axis].checked_sub(by)?;
        }
        (next.min[axis] <= next.max[axis]).then_some(next)
    }

    /// Take a number of blocks off every side. `None` if nothing is left.
    pub fn shrunk(&self, by: u32) -> Option<Self> {
        let min = self.min.map(|n| n.saturating_add_unsigned(by));
        let max = self.max.map(|n| n.saturating_sub_unsigned(by));
        (0..3)
            .all(|i| min[i] <= max[i])
            .then_some(Self { min, max })
    }

    /// The same box somewhere else. `None` where the coordinates end.
    pub fn moved(&self, by: Pos) -> Option<Self> {
        let mut next = *self;
        for axis in 0..3 {
            next.min[axis] = next.min[axis].checked_add(by[axis])?;
            next.max[axis] = next.max[axis].checked_add(by[axis])?;
        }
        Some(next)
    }

    /// Whether the block lies on one of the six faces.
    pub fn on_face(&self, pos: Pos) -> bool {
        self.contains(pos) && (0..3).any(|i| pos[i] == self.min[i] || pos[i] == self.max[i])
    }

    /// Number of columns of 16 by 16 blocks. Computed without listing them.
    pub fn chunk_count(&self) -> u64 {
        self.tiles(4)
    }

    fn tiles(&self, shift: u32) -> u64 {
        let span = |i: usize| {
            (i64::from(self.max[i] >> shift) - i64::from(self.min[i] >> shift) + 1) as u64
        };
        span(0).saturating_mul(span(2))
    }

    /// Chunk columns, ordered by Z, then X. Check [`Self::chunk_count`] first.
    pub fn chunks(&self) -> impl Iterator<Item = [i32; 2]> + use<> {
        self.tile_list(4)
    }

    /// Region files (512 by 512 blocks), in the same order.
    pub fn regions(&self) -> impl Iterator<Item = [i32; 2]> + use<> {
        self.tile_list(9)
    }

    fn tile_list(&self, shift: u32) -> impl Iterator<Item = [i32; 2]> + use<> {
        let [x0, _, z0] = self.min.map(|n| n >> shift);
        let [x1, _, z1] = self.max.map(|n| n >> shift);
        (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| [x, z]))
    }

    /// Every block: chunk by chunk, then by height, Z and X. This is the
    /// order of all changes, so a batch stays within few chunks.
    pub fn positions(&self) -> impl Iterator<Item = Pos> + use<> {
        let (min, max) = (self.min, self.max);
        self.chunks().flat_map(move |[cx, cz]| {
            // A selected chunk lies in the coordinate range, so neither edge
            // of it can overflow.
            let (x0, x1) = (min[0].max(cx << 4), max[0].min((cx << 4) | 15));
            let (z0, z1) = (min[2].max(cz << 4), max[2].min((cz << 4) | 15));
            (min[1]..=max[1])
                .flat_map(move |y| (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| [x, y, z])))
        })
    }
}
