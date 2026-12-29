//! Lighting proofs for the same piece of scenery at three hours.

use atoll_tide::{Frame, GLOW, Ink, Mood, Rng, bayer, ink::*};

pub(super) struct Light {
    pub mood: Mood,
    pub lit: bool,
    pub sky: [Ink; 10],
    pub cloud: [Ink; 3],
    pub water: [Ink; 3],
    pub reflection: [Ink; 4],
    halo: [Ink; 3],
    moon: bool,
}

impl Light {
    pub(super) fn at(at: f32) -> Self {
        if at < 0.25 {
            Self {
                mood: Mood::DAWN,
                lit: false,
                sky: [
                    BLUE_11, BLUE_13, BLUE_15, BLUE_17, BLUE_18, SKY_8, SKY_9, SKY_10, WOOD_6,
                    WOOD_8,
                ],
                cloud: [VIOLET_17, WOOD_7, WHITE_2],
                water: [BLUE_15, BLUE_18, SKY_8],
                reflection: [SKY_9, GOLD_3, WHITE_2, SKY_10],
                halo: [SKY_9, SKY_10, GOLD_3],
                moon: false,
            }
        } else if at < 0.75 {
            Self {
                mood: Mood::DUSK,
                lit: true,
                sky: [
                    INDIGO_4, INDIGO_6, INDIGO_8, VIOLET_5, VIOLET_7, PINK_4, PINK_6, PINK_7,
                    RED_8, WOOD_5,
                ],
                cloud: [PINK_7, PINK_8, PINK_11],
                water: [INDIGO_9, INDIGO_8, INDIGO_13],
                reflection: [VIOLET_15, RED_8, GOLD_2, VIOLET_14],
                halo: [PINK_8, RED_9, WOOD_8],
                moon: false,
            }
        } else {
            Self {
                mood: Mood::NIGHT,
                lit: true,
                sky: [
                    BLUE_2, BLUE_3, BLUE_4, INDIGO_4, INDIGO_6, INDIGO_8, INDIGO_9, INDIGO_10,
                    VIOLET_9, VIOLET_12,
                ],
                cloud: [VIOLET_5, VIOLET_8, VIOLET_16],
                water: [BLUE_3, BLUE_4, INDIGO_12],
                reflection: [INDIGO_13, VIOLET_16, WHITE_2 | GLOW, BLUE_17],
                halo: [INDIGO_8, INDIGO_13, VIOLET_17],
                moon: true,
            }
        }
    }

    pub(super) fn sun_or_moon(&self, f: &mut Frame, top: i32, x: i32, y: i32, radius: i32) {
        if self.moon {
            let mut rng = Rng::new(0x5ea);
            for i in 0..f.w() / 8 {
                let u = rng.range(0, f.w());
                let v = rng.range(top + 2, y + radius);
                if (u - x).abs() <= 2 * radius {
                    continue;
                }
                if i % 8 == 0 {
                    f.rect(u - 1, v, 3, 1, VIOLET_18);
                    f.rect(u, v - 1, 1, 3, VIOLET_18);
                }
                f.set(
                    u,
                    v,
                    if i % 3 == 0 {
                        WHITE_1 | GLOW
                    } else {
                        VIOLET_18
                    },
                );
            }
        }
        let [outer, mid, inner] = self.halo;
        for (r, seen, ink) in [
            (radius * 2, 4, outer),
            (radius * 3 / 2, 9, mid),
            (radius + 2, 13, inner),
        ] {
            for dy in -r..r {
                for dx in -r..r {
                    if bayer(dx, dy) < seen && y + dy >= top {
                        f.set(x + dx, y + dy, ink);
                    }
                }
            }
        }
        let left = x - radius;
        let upper = y - radius;
        let w = radius * 2;
        if self.moon {
            f.rect(left, upper, w, w, VIOLET_19 | GLOW);
            f.rect(left, upper, w - 1, w - 2, WHITE_1 | GLOW);
            let unit = radius / 5;
            for (u, v, side) in [(2, 2, 2), (4, 3, 1), (8, 2, 1), (6, 6, 2), (5, 7, 1)] {
                f.rect(
                    left + u * unit,
                    upper + v * unit,
                    side * unit,
                    side * unit,
                    VIOLET_19 | GLOW,
                );
            }
        } else {
            f.rect(left, upper, w, w, GOLD_3 | GLOW);
            f.rect(left + 1, upper + 1, w - 2, w - 4, WHITE_2 | GLOW);
        }
    }
}
