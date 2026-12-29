//! Orthographic, palette-indexed voxel dioramas. Y is up, and the camera
//! looks from +Z towards the origin at zero yaw. Build a [Grid] once and
//! keep its [Model] and a [Renderer] across frames.

mod mesh;
mod raster;

pub use mesh::{Grid, Model};
pub use raster::{Camera, Renderer};

use crate::Ink;

/// A block's ramp runs from deep shade to the brightest light.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Block {
    ramp: [Ink; 6],
    water: bool,
}

impl Block {
    /// Empty space. It neither occludes light nor hides adjacent faces.
    pub const AIR: Self = Self::solid([0; 6]);

    /// Matte or emissive stone, wood, glass, etc. Use glowing inks for lit windows.
    pub const fn solid(ramp: [Ink; 6]) -> Self {
        Self { ramp, water: false }
    }

    /// Wavelets on top and moving streaks on vertical falls.
    pub const fn water(ramp: [Ink; 6]) -> Self {
        Self { ramp, water: true }
    }
}

/// A moving front that reveals the original inks inside a sphere.
#[derive(Clone, Copy)]
pub struct Reveal {
    /// Centre in grid coordinates.
    pub origin: [f32; 3],
    /// In blocks. Negative keeps the entire model tinted.
    pub radius: f32,
    /// Replacement ramp outside the sphere.
    pub tint: [Ink; 6],
}

/// Dynamic drawing controls. All heights count from the bottom of the grid.
#[derive(Clone, Copy)]
pub struct Style {
    /// Number of complete layers plus the fraction of the next to assemble.
    pub built: f32,
    /// Hide all blocks at and above this height.
    pub cut: u8,
    /// Optional material for newly exposed cross sections only.
    pub section: Option<Block>,
    /// Optional colour transition.
    pub reveal: Option<Reveal>,
    /// Seconds since the start of the animation.
    pub time: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            built: 255.,
            cut: 255,
            section: None,
            reveal: None,
            time: 0.,
        }
    }
}
