//! The feet and the masonry use the same surfaces. Height is positive upwards.
//! Each layout has 26 stones, so every stone has a destination during a switch.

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

pub(super) const TILES: usize = 26;
pub(super) const EDGE: f32 = 144.0;
pub(super) const WATER: f32 = -51.0;
pub(super) const HILL: f32 = 17.0;

#[derive(Clone, Copy, Debug)]
pub(super) struct Surface {
    pub left: f32,
    pub right: f32,
    pub height: f32,
    stones: usize,
}

impl Surface {
    const fn new(left: f32, right: f32, height: f32, stones: usize) -> Self {
        Self {
            left,
            right,
            height,
            stones,
        }
    }

    pub(super) fn contains(self, x: f32) -> bool {
        (self.left..=self.right).contains(&x)
    }

    pub(super) fn middle(self) -> f32 {
        (self.left + self.right) * 0.5
    }
}

pub(super) const COURSE: [Surface; 6] = [
    Surface::new(-144., -104., 0., 5),
    Surface::new(-88., -56., 12., 4),
    Surface::new(-40., -8., 24., 4),
    Surface::new(8., 40., 36., 4),
    Surface::new(56., 88., 48., 4),
    Surface::new(104., 144., 60., 5),
];

const BRIDGE: [Surface; 5] = [
    Surface::new(-144., -84., 0., 5),
    Surface::new(-104., -68., 36., 3),
    Surface::new(-60., 60., 0., 10),
    Surface::new(68., 104., 36., 3),
    Surface::new(84., 144., 0., 5),
];
const RING: [Surface; 1] = [Surface::new(-EDGE, EDGE, 0., TILES)];

#[derive(Clone, Copy, Default)]
pub(super) struct Tile {
    pub x: f32,
    pub height: f32,
    pub width: f32,
    pub turf: bool,
    /// Half turns. Only the turning stones expose their side face.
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
            let width = (platform.right - platform.left) / platform.stones as f32;
            for k in 0..platform.stones {
                tiles[start + k] = Tile {
                    x: platform.left + (k as f32 + 0.5) * width,
                    height: platform.height,
                    width,
                    turf: platform.height > 0.0 || self == Self::Parkour,
                    turn: 0.0,
                };
            }
            start += platform.stones;
        }
        tiles
    }
}
