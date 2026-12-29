//! Orthographic, palette-indexed voxel dioramas. Y is up, and the camera
//! looks from +Z towards the origin at zero yaw. Build a [Grid] once and
//! keep its [Model] and a [Renderer] across frames.

mod mesh;
mod raster;

pub use mesh::{Grid, Model};
pub use raster::{Camera, Renderer};

use crate::Ink;

/// Eight rows of eight samples. A dot keeps the block shade, `+` and
/// `-` raise and lower it, and `=` lowers it by two steps. The matching
/// symbols for the accent ramp are `x`, `X`, `o`, and `O`.
pub type Tile = [&'static [u8; 8]; 8];

/// The two repeating face patterns of a material. The top's axes are
/// +X and +Z. A side's rows run from ceiling to floor.
#[derive(PartialEq, Eq)]
pub struct Texture {
    /// Up-facing texels.
    pub top: Tile,
    /// Texels on each vertical face.
    pub side: Tile,
    /// A second ramp for contrasting materials such as mortar.
    pub accent: [Ink; 6],
}

/// A block's ramp runs from deep shade to the brightest light.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Block {
    ramp: [Ink; 6],
    water: bool,
    anchor: u8,
    texture: Option<&'static Texture>,
}

impl Block {
    /// Empty space. It neither occludes light nor hides adjacent faces.
    pub const AIR: Self = Self::solid([0; 6]);

    /// Matte or emissive stone, wood, glass, etc. Use glowing inks for lit windows.
    pub const fn solid(ramp: [Ink; 6]) -> Self {
        Self {
            ramp,
            water: false,
            anchor: 0,
            texture: None,
        }
    }

    /// Wavelets on top and moving streaks on vertical falls.
    pub const fn water(ramp: [Ink; 6]) -> Self {
        Self {
            ramp,
            water: true,
            anchor: 0,
            texture: None,
        }
    }

    /// Paint a fixed pair of tiles onto each block, sharing the pattern
    /// across all instances. Subpixel faces revert to the base colour.
    pub const fn painted(mut self, texture: &'static Texture) -> Self {
        self.texture = Some(texture);
        self
    }

    /// Hang from the specified course, measured from the bottom. A vine
    /// or waterfall disappears with its support when sectioned, and
    /// grows down from that level as colour reaches it during a reveal.
    pub const fn hanging(mut self, course: u8) -> Self {
        self.anchor = course;
        self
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

impl Reveal {
    fn distance_squared(self, at: [f32; 3]) -> f32 {
        let [x, y, z] = std::array::from_fn(|i| at[i] - self.origin[i]);
        x * x + y * y + z * z
    }

    /// Check whether an attached sprite has crossed the same colour
    /// boundary as the blocks at its feet.
    pub fn contains(self, at: [f32; 3]) -> bool {
        self.radius >= 0. && self.distance_squared(at) <= self.radius * self.radius
    }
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
