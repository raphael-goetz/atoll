//! Palette, pixel drawing and lamplight for the Atoll voyage.

pub mod ease;
mod effects;
pub use effects::ramp_swap;
mod font;
mod frame;
mod screen;
mod sprite;

pub use font::Font;
pub use frame::Frame;
pub use screen::{Mood, Screen};
pub use sprite::{How, Rect, Sprite, Strip};

/// A palette index, optionally marked with [`GLOW`]. Zero is transparent.
pub type Ink = u8;
/// Self-lit pixels retain their painted brightness in shade.
pub const GLOW: Ink = 0x80;

/// Colours from the shared palette.
pub mod ink {
    include!(concat!(env!("OUT_DIR"), "/ink.rs"));
}
pub use ink::{NAMES, RGB};

/// A four by four ordered dither threshold, independent of the frame number.
#[inline]
pub fn bayer(x: i32, y: i32) -> u8 {
    const MATRIX: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    MATRIX[((y & 3) * 4 + (x & 3)) as usize]
}

/// Small deterministic generator for animation and scenery.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u32);

impl Rng {
    /// Seed a new stream. Zero is also a valid seed.
    pub const fn new(seed: u32) -> Self {
        Self(seed)
    }

    /// The next 32 random bits.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u32 {
        // A Weyl sequence with a reversible output mixer keeps nearby seeds apart.
        self.0 = self.0.wrapping_add(0x9e37_79b9);
        let mut v = self.0;
        v = (v ^ (v >> 16)).wrapping_mul(0x21f0_aaad);
        v = (v ^ (v >> 15)).wrapping_mul(0x735a_2d97);
        v ^ (v >> 15)
    }

    /// An integer in [a, b), or a for an empty range.
    pub fn range(&mut self, a: i32, b: i32) -> i32 {
        let span = b.max(a).abs_diff(a);
        a.wrapping_add(((u64::from(self.next()) * u64::from(span)) >> 32) as i32)
    }

    /// A fraction in [0, 1).
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
}

pub mod voxel;
