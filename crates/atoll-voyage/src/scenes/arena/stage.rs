//! The feet and the masonry use the same surfaces. Height is positive upwards.
//! Each layout has 18 blocks, so every block has a destination during a switch.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Game {
    #[default]
    Capture,
    Ring,
    Parkour,
}

impl Game {
    pub(super) fn from_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::Capture),
            1 => Some(Self::Ring),
            2 => Some(Self::Parkour),
            _ => None,
        }
    }

    pub(super) fn limit(self) -> i32 {
        match self {
            Self::Capture => 100,
            Self::Ring => 9,
            Self::Parkour => 10,
        }
    }
}

pub(super) const TILES: usize = 18;
pub(super) const EDGE: f32 = 144.0;
pub(super) const RING_EDGE: f32 = EDGE - 16.;
pub(super) const WATER: f32 = -51.0;
pub(super) const HILL: f32 = 16.0;

#[derive(Clone, Copy, Debug)]
pub(super) struct Surface {
    pub left: f32,
    pub right: f32,
    pub height: f32,
    blocks: &'static str,
}

impl Surface {
    pub(super) fn plank(center: f32) -> Self {
        Self::new(((center - 8.) / 16.) as i32, 0, "p")
    }

    const fn new(col: i32, level: i32, blocks: &'static str) -> Self {
        Self {
            left: (col * 16) as f32,
            right: (col + blocks.len() as i32) as f32 * 16.,
            height: (level * 16) as f32,
            blocks,
        }
    }

    pub(super) fn contains(self, x: f32) -> bool {
        (self.left..=self.right).contains(&x)
    }

    pub(super) fn middle(self) -> f32 {
        (self.left + self.right) * 0.5
    }
}

pub(super) const COURSE: [Surface; 5] = [
    Surface::new(-9, 0, "ggg"),
    Surface::new(-5, 1, "ggg"),
    Surface::new(-1, 2, "gg"),
    Surface::new(2, 3, "ggg"),
    Surface::new(6, 4, "ggg"),
];

const BRIDGE: [Surface; 5] = [
    Surface::new(-9, 0, "ggbp"),
    Surface::new(-6, 2, "gg"),
    Surface::new(-3, 0, "pbvvbp"),
    Surface::new(4, 2, "gg"),
    Surface::new(5, 0, "pbgg"),
];
const RING: [Surface; 1] = [Surface::new(-9, 0, "uvbvbbvbbvbbvbbvbu")];

#[derive(Clone, Copy, Default)]
pub(super) struct Tile {
    pub x: f32,
    pub height: f32,
    pub width: f32,
    pub face: char,
    /// Quarter turns. Only the turning stones expose their side face.
    pub turn: f32,
}

impl Game {
    pub(super) fn platforms(self) -> &'static [Surface] {
        match self {
            Self::Capture => &BRIDGE,
            Self::Ring => &RING,
            Self::Parkour => &COURSE,
        }
    }

    pub(super) fn tiles(self) -> [Tile; TILES] {
        let mut tiles = [Tile::default(); TILES];
        let mut start = 0;
        for platform in self.platforms() {
            for (k, face) in platform.blocks.chars().enumerate() {
                tiles[start] = Tile {
                    x: platform.left + k as f32 * 16. + 8.,
                    height: platform.height,
                    width: 16.,
                    face,
                    turn: 0.0,
                };
                start += 1;
            }
            if self == Game::Parkour && platform.height > 0. {
                // Root the higher steps in a hanging stone, outside the foot path.
                tiles[start] = Tile {
                    x: platform.left + 24.,
                    height: platform.height - 16.,
                    width: 16.,
                    face: 'm',
                    turn: 0.,
                };
                start += 1;
            }
        }
        debug_assert_eq!(start, TILES);
        tiles
    }
}
