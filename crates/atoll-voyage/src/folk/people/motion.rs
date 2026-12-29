//! Key the ends of straight cuboid limbs in the ground plane. Each half
//! stride exchanges the near and far limbs. A scarf follows one beat later.

use super::{Act, Actor, Point, cycle};

pub(super) struct Pose {
    pub shoulder: Point,
    pub head: Point,
    pub arms: [Point; 2],
    pub legs: [Point; 2],
    pub drag: i32,
}

struct Stride {
    height: i32,
    arms: [Point; 2],
    legs: [Point; 2],
}

// Reach, plant, pass and push. The far heel travels from ahead of the
// body to behind it, while the near hand moves in the opposite direction
// to the near heel. The planted foot stays level during the weight shift.
const RUN: [Stride; 4] = [
    Stride {
        height: -1,
        arms: [(-6, -6), (7, -8)],
        legs: [(5, -3), (-6, -3)],
    },
    Stride {
        height: 0,
        arms: [(-5, -5), (5, -6)],
        legs: [(3, -2), (-5, -4)],
    },
    Stride {
        height: 0,
        arms: [(-2, -4), (2, -4)],
        legs: [(-1, -2), (0, -4)],
    },
    Stride {
        height: -1,
        arms: [(5, -6), (-4, -5)],
        legs: [(-4, -2), (2, -4)],
    },
];
const WALK: [Stride; 4] = [
    Stride {
        height: 0,
        arms: [(-4, -5), (4, -5)],
        legs: [(3, -2), (-3, -2)],
    },
    Stride {
        height: 0,
        arms: [(-3, -4), (3, -4)],
        legs: [(1, -2), (-2, -3)],
    },
    Stride {
        height: -1,
        arms: [(0, -5), (-1, -5)],
        legs: [(0, -2), (1, -3)],
    },
    Stride {
        height: -1,
        arms: [(3, -5), (-3, -5)],
        legs: [(-2, -2), (3, -3)],
    },
];

impl Actor<'_> {
    pub(super) fn pose(&self) -> Pose {
        use Act::*;
        let t = self.t;
        let running = self.act == Run;
        if running || self.act == Walk {
            let frame = cycle(t, if running { 16. } else { 10. }, 8);
            let strides = if running { &RUN } else { &WALK };
            let key = &strides[frame % 4];
            let mut arms = key.arms;
            let mut legs = key.legs;
            if frame >= 4 {
                arms.swap(0, 1);
                legs.swap(0, 1);
            }
            return Pose {
                shoulder: (i32::from(running), -9 + key.height),
                head: (i32::from(running), -9 + key.height),
                arms,
                legs,
                drag: strides[(frame + 3) % 4].height,
            };
        }
        let breathe = cycle(t + f32::from(self.who.phase) * 0.004, 1.56, 4) == 3;
        let beat = cycle(t, 8., 8);
        let rise = match self.act {
            a if a.seated() => 3,
            Land => 1,
            Jump => -1,
            Cheer => [0, 1, 0, -1, -1, -1, 0, 0][beat],
            Hammer => [0, 0, -1, -1, 0, 1, 1, 0][beat],
            _ => 0,
        };
        let lean = match self.act {
            Land | Jump => 1,
            Hammer if beat == 5 || beat == 6 => 1,
            _ => 0,
        };
        let lift = i32::from(
            breathe && matches!(self.act, Stand | StandBack | Look | Talk | Sit | SitBack),
        );
        let mut p = Pose {
            shoulder: (lean, -9 + rise),
            head: (lean, -9 + rise - lift),
            arms: [(3, -5 + rise), (-5, -5 + rise)],
            legs: [(1, -2), (-2, -2)],
            drag: -i32::from(cycle(t, 3.8, 5) < 2),
        };
        if self.act.seated() {
            p.legs = if self.act.back() {
                [(3, -2), (-4, -2)]
            } else {
                [(4, -2), (1, -2)]
            };
        }
        match self.act {
            Jump => {
                p.legs = RUN[3].legs;
                p.arms = [(8, -12), (-6, -6)];
                p.drag = 1;
            }
            Fall => {
                p.legs = [(3, -2), (-3, -3)];
                p.arms = [(7, -9), (-8, -9)];
                p.drag = -2;
            }
            Land => {
                p.legs = [(2, -2), (-3, -2)];
                p.arms = [(5, -3), (-5, -4)];
            }
            Wave | WaveBack | SitWaveBack => {
                let swing = [6, 7, 8, 8, 7, 6, 6, 6][beat];
                p.arms[0] = (swing, -12 + rise + i32::from(swing == 8));
            }
            Cheer => {
                p.arms = [(7, -11 + rise), (-8, -11 + rise)];
                if rise < 0 {
                    p.legs = [(2, -3), (-3, -3)];
                }
            }
            Carry => p.arms = [(8, -6), (4, -6)],
            Point | PointBack => p.arms[0] = (7, -7),
            Fish => {
                let pull = match cycle(t, 6., 31) {
                    21 | 24 => -1,
                    22 | 23 => -2,
                    _ => 0,
                };
                p.arms = [(6, -6 + pull), (3, -5 + pull)];
                p.head = (i32::from(pull == 0), -9 + pull / 2);
            }
            Hammer => {
                p.arms[0] = [
                    (7, -8),
                    (7, -10),
                    (6, -12),
                    (6, -12),
                    (8, -9),
                    (8, -5),
                    (8, -5),
                    (7, -6),
                ][beat]
            }
            Paint => p.arms[0] = (7, -8 + [0, -1, -2, -1, 0, 1, 2, 1][beat]),
            Sleep => p.head = (1, -5 - i32::from(breathe)),
            Look => p.head = (-1, -10),
            _ => {}
        }
        p
    }
}
