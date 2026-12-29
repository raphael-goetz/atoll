//! Hand keyed elbow, wrist, knee and heel positions in the ground plane.
//! Each half stride exchanges front and back limbs. The extremities cross
//! behind the body on the passing frame, then clear it again on takeoff.

use super::{Act, Actor, Point, cycle, offset};

#[derive(Clone, Copy)]
pub(super) struct Limb(pub Point, pub Point);

impl Limb {
    fn shift(self, dy: i32) -> Self {
        Self(offset(self.0, (0, dy)), offset(self.1, (0, dy)))
    }
}

pub(super) struct Pose {
    pub shoulder: Point,
    pub head: Point,
    pub arms: [Limb; 2],
    pub legs: [Limb; 2],
    pub drag: i32,
}

struct Stride {
    height: i32,
    arms: [Limb; 2],
    legs: [Limb; 2],
}

// The far heel goes from reaching for the ground to passing under the hip.
// Only the two middle poses touch the ground. Hands oppose the knees.
const RUN: [Stride; 4] = [
    Stride {
        height: -1,
        arms: [Limb((-4, -8), (-6, -6)), Limb((4, -8), (7, -10))],
        legs: [Limb((3, -6), (5, -3)), Limb((-3, -4), (-6, -3))],
    },
    Stride {
        height: 0,
        arms: [Limb((-4, -7), (-5, -5)), Limb((3, -6), (5, -8))],
        legs: [Limb((3, -4), (3, -2)), Limb((-2, -4), (-5, -4))],
    },
    Stride {
        height: 0,
        arms: [Limb((-2, -6), (0, -5)), Limb((1, -6), (3, -6))],
        legs: [Limb((0, -4), (-1, -2)), Limb((2, -5), (-1, -4))],
    },
    Stride {
        height: -1,
        arms: [Limb((4, -7), (6, -9)), Limb((-3, -7), (-4, -5))],
        legs: [Limb((-2, -4), (-4, -2)), Limb((3, -6), (2, -4))],
    },
];
const WALK: [Stride; 4] = [
    Stride {
        height: 0,
        arms: [Limb((-2, -6), (-3, -5)), Limb((2, -6), (3, -5))],
        legs: [Limb((2, -4), (3, -2)), Limb((-2, -4), (-3, -2))],
    },
    Stride {
        height: 0,
        arms: [Limb((-2, -6), (-2, -5)), Limb((1, -6), (2, -5))],
        legs: [Limb((1, -4), (1, -2)), Limb((-1, -4), (-2, -3))],
    },
    Stride {
        height: -1,
        arms: [Limb((0, -7), (1, -5)), Limb((-1, -7), (0, -5))],
        legs: [Limb((0, -4), (0, -2)), Limb((2, -5), (1, -3))],
    },
    Stride {
        height: -1,
        arms: [Limb((1, -7), (2, -5)), Limb((-2, -7), (-2, -5))],
        legs: [Limb((-1, -4), (-2, -2)), Limb((2, -4), (3, -3))],
    },
];

impl Actor<'_> {
    pub(super) fn pose(&self) -> Pose {
        use Act::*;
        let t = self.t;
        let running = self.act == Run;
        if running || self.act == Walk {
            let frame = cycle(t, if running { 16.0 } else { 10.0 }, 8);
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
        let beat = cycle(t, 8.0, 8);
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
        let mut p = Pose {
            shoulder: (lean, -9 + rise),
            head: (
                lean,
                -9 + rise
                    - i32::from(
                        breathe
                            && matches!(self.act, Stand | StandBack | Look | Talk | Sit | SitBack),
                    ),
            ),
            arms: [
                Limb((2, -7), (3, -5)).shift(rise),
                Limb((-3, -7), (-3, -5)).shift(rise),
            ],
            legs: [Limb((1, -4), (1, -2)), Limb((-2, -4), (-2, -2))],
            drag: -i32::from(cycle(t, 3.8, 5) < 2),
        };
        if self.act.seated() {
            p.legs = if self.act.back() {
                [Limb((2, -3), (3, -2)), Limb((-2, -3), (-4, -2))]
            } else {
                [Limb((3, -3), (4, -2)), Limb((0, -3), (1, -2))]
            };
        }
        match self.act {
            Jump => {
                p.legs = RUN[3].legs;
                p.arms = [Limb((4, -11), (6, -13)), Limb((-3, -8), (-4, -7))];
                p.drag = 1;
            }
            Fall => {
                p.legs = [Limb((2, -4), (3, -2)), Limb((-1, -4), (-3, -3))];
                p.arms = [Limb((4, -9), (5, -11)), Limb((-4, -9), (-5, -11))];
                p.drag = -2;
            }
            Land => {
                p.legs = [Limb((3, -3), (2, -2)), Limb((-1, -3), (-3, -2))];
                p.arms = [Limb((3, -5), (4, -3)), Limb((-3, -6), (-4, -5))];
            }
            Wave | WaveBack | SitWaveBack => {
                let swing = [5, 6, 7, 7, 6, 5, 5, 5][beat];
                p.arms[0] = Limb((5, -9), (swing, -12)).shift(rise);
            }
            Cheer => {
                p.arms = [
                    Limb((5, -9), (6, -12)).shift(rise),
                    Limb((-5, -9), (-6, -12)).shift(rise),
                ];
                if rise < 0 {
                    p.legs = [Limb((2, -5), (2, -3)), Limb((-2, -5), (-3, -3))];
                }
            }
            Carry => p.arms = [Limb((4, -6), (7, -6)), Limb((-1, -6), (3, -6))],
            Point | PointBack => p.arms[0] = Limb((4, -9), (6, -10)),
            Fish => {
                let tug = cycle(t, 6., 31);
                let pull = match tug {
                    21 | 24 => -1,
                    22 | 23 => -2,
                    _ => 0,
                };
                p.arms = [
                    Limb((3, -6), (5, -7 + pull)),
                    Limb((-1, -6), (2, -6 + pull)),
                ];
                p.head = (i32::from(pull == 0), -9 + pull / 2);
            }
            Hammer => {
                p.arms[0] = [
                    Limb((4, -7), (5, -8)),
                    Limb((4, -8), (5, -10)),
                    Limb((4, -10), (5, -12)),
                    Limb((4, -10), (5, -12)),
                    Limb((4, -8), (6, -9)),
                    Limb((4, -6), (6, -5)),
                    Limb((4, -6), (6, -5)),
                    Limb((3, -6), (5, -6)),
                ][beat];
            }
            Paint => p.arms[0] = Limb((3, -7), (5, -8 + p.drag)),
            Sleep => p.head = (1, -5 - i32::from(breathe)),
            Look => p.head = (-1, -10),
            _ => {}
        }
        p
    }
}
