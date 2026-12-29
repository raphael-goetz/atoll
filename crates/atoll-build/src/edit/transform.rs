use super::Pos;

/// A mirror image followed by quarter turns about the vertical axis, both
/// about the origin block. Any sequence of turns and mirrors is one of these
/// eight.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Transform {
    mirrored: bool,
    turns: u8,
}

// Even an integer translation can round a point onto the next block's
// lower face. Keep the point strictly below that face at each step.
pub(super) fn shift(point: f64, blocks: f64) -> f64 {
    (point + blocks).min((point.floor() + blocks + 1.0).next_down())
}

impl Transform {
    /// Leave everything as it is.
    pub const IDENTITY: Self = Self {
        mirrored: false,
        turns: 0,
    };

    /// All eight, for exhaustive checks.
    pub fn all() -> impl Iterator<Item = Self> {
        [false, true]
            .into_iter()
            .flat_map(|mirrored| (0..4).map(move |turns| Self { mirrored, turns }))
    }

    /// Then turn clockwise as seen from above, sending north to east.
    #[must_use]
    pub fn turned(self, quarters: i32) -> Self {
        Self {
            turns: (i32::from(self.turns) + quarters.rem_euclid(4)) as u8 % 4,
            ..self
        }
    }

    /// Then mirror along X, swapping east and west.
    #[must_use]
    pub fn mirrored_x(self) -> Self {
        Self {
            mirrored: !self.mirrored,
            turns: (4 - self.turns) % 4,
        }
    }

    /// Then mirror along Z, swapping north and south.
    #[must_use]
    pub fn mirrored_z(self) -> Self {
        self.mirrored_x().turned(2)
    }

    /// Whether to mirror along X before turning.
    pub fn is_mirrored(self) -> bool {
        self.mirrored
    }

    /// Clockwise quarter turns after the mirror, below four.
    pub fn turns(self) -> u8 {
        self.turns
    }

    /// Move a block relative to the origin block. `None` on overflow.
    pub fn block(self, [mut x, y, mut z]: Pos) -> Option<Pos> {
        if self.mirrored {
            x = x.checked_neg()?;
        }
        for _ in 0..self.turns {
            (x, z) = (z.checked_neg()?, x);
        }
        Some([x, y, z])
    }

    /// Move a point relative to the origin block's lowest corner. Turning is
    /// about the block's middle, so points stay in the block they belong to.
    pub fn point(self, [mut x, y, mut z]: [f64; 3]) -> [f64; 3] {
        // A reflected lower face lands exactly on the exclusive upper face.
        let reflect = |n: f64| (1.0 - n).min((1.0 - n.floor()).next_down());
        if self.mirrored {
            x = reflect(x);
        }
        for _ in 0..self.turns {
            (x, z) = (reflect(z), x);
        }
        [x, y, z]
    }

    /// Turn a yaw, in degrees from 0 to below 360.
    pub fn yaw(self, yaw: f32) -> f32 {
        let yaw = if self.mirrored { -yaw } else { yaw };
        let turned = (yaw + 90.0 * f32::from(self.turns)).rem_euclid(360.0);
        // rem_euclid of a tiny negative number rounds up to the modulus.
        if turned >= 360.0 { 0.0 } else { turned }
    }
}
