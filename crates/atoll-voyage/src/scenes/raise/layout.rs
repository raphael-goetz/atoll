//! Four native pixel sizes keep the foreground in front of two smaller islets.

use atoll_tide::{
    Sprite,
    ease::{smooth, span},
};

use crate::{Side, art::raise::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Gate,
    Lighthouse,
    Arena,
    Store,
    Workshop,
}

use Place::*;

/// The far shore must be drawn first, independently of the order of arrival.
pub(super) const BACK_TO_FRONT: [usize; 5] = [3, 4, 2, 1, 0];
const ORDER: [Place; 5] = [Gate, Lighthouse, Arena, Store, Workshop];

pub(super) fn stage(at: f32, index: usize) -> f32 {
    let start = 0.12 + index as f32 * 0.105;
    span(at, start, start + 0.26)
}

pub(super) fn risen(at: f32) -> usize {
    (0..5).take_while(|&i| stage(at, i) >= 0.78).count()
}

#[derive(Clone, Copy)]
pub(super) struct Island {
    pub place: Place,
    pub art: &'static Sprite,
    pub root: Option<&'static Sprite>,
    pub x: i32,
    pub water: i32,
    pub phase: f32,
}

impl Island {
    pub(super) fn width(self) -> i32 {
        self.art.w()
    }

    pub(super) fn cliff(self) -> i32 {
        let percent = match self.place {
            Gate | Arena | Workshop => 41,
            Lighthouse => 34,
            Store => 47,
        };
        (self.art.h() * percent + 50) / 100
    }

    /// The rock hesitates under the surface, then heaves up, dips and settles.
    pub(super) fn grass(self) -> i32 {
        let p = self.phase;
        let lift = smooth(span(p, 0.19, 0.58)) + 0.10 * smooth(span(p, 0.42, 0.58))
            - 0.14 * smooth(span(p, 0.58, 0.72))
            + 0.04 * smooth(span(p, 0.72, 0.87));
        self.water - (lift * self.cliff() as f32).round() as i32
    }

    pub(super) fn top(self) -> i32 {
        let p = self.phase;
        let height = self.art.h() - self.cliff();
        let lift = smooth(span(p, 0.42, 0.75)) + 0.05 * smooth(span(p, 0.64, 0.75))
            - 0.05 * smooth(span(p, 0.75, 0.88));
        self.grass() - (lift * height as f32).round() as i32
    }

    /// Fractional position on the unscaled sprite, relative to its top left.
    pub(super) fn point(self, u: i32, v: i32) -> (i32, i32) {
        (
            self.x + (u - 50) * self.width() / 100,
            self.top() + v * self.art.h() / 100,
        )
    }

    pub(super) fn light(self) -> f32 {
        smooth(span(self.phase, 0.73, 0.84))
    }
}

pub(super) struct Layout {
    pub tall: bool,
    pub horizon: i32,
    pub cut: i32,
    pub islands: [Island; 5],
}

impl Layout {
    pub(super) fn new(w: i32, h: i32, side: Side, at: f32) -> Self {
        let tall = h > w || side == Side::Top || w < 290;
        let (left, span) = if tall {
            (0, w)
        } else {
            (w * 41 / 100, w - w * 41 / 100)
        };
        let tier = match (span, h) {
            (330.., 310..) if !tall || h >= 500 => 0,
            (250.., 240..) if !tall || h >= 445 => 1,
            (184.., 230..) if !tall || h >= 335 => 2,
            _ => 3,
        };
        let art = [
            [
                &GATE_GRAND,
                &BEACON_GRAND,
                &ARENA_GRAND,
                &DEPOT_GRAND,
                &MILL_GRAND,
            ],
            [
                &GATE_WIDE,
                &BEACON_WIDE,
                &ARENA_WIDE,
                &DEPOT_WIDE,
                &MILL_WIDE,
            ],
            [
                &GATE_COVE,
                &BEACON_COVE,
                &ARENA_COVE,
                &DEPOT_COVE,
                &MILL_COVE,
            ],
            [
                &GATE_TINY,
                &BEACON_TINY,
                &ARENA_TINY,
                &DEPOT_TINY,
                &MILL_TINY,
            ],
        ][tier];
        let roots = [
            [&KEEL_GRAND, &REEF_GRAND, &SPUR_GRAND],
            [&KEEL_WIDE, &REEF_WIDE, &SPUR_WIDE],
            [&KEEL_COVE, &REEF_COVE, &SPUR_COVE],
            [&KEEL_TINY, &REEF_TINY, &SPUR_TINY],
        ][tier];
        let cut = if tall { h * 80 / 100 } else { h * 69 / 100 };
        // As the two outer islets surface the camera tips down a little.
        // Keep the near waterline fixed, exposing more water on the far side.
        let tilt = smooth(atoll_tide::ease::span(at, 0.34, 0.60));
        let horizon = if tall {
            (h as f32 * (0.685 - tilt * 0.075)).round() as i32
        } else {
            (h as f32 * (0.593 - tilt * 0.123)).round() as i32
        };
        let water = cut - if tall { h / 20 } else { h / 18 };
        let x0 = left + span - art[0].w() / 2 - (span / 30).max(3);
        let x2 = left + art[2].w() / 2 + span / 60;
        let x1 = (x0 + x2) / 2 + (art[2].w() - art[0].w()) / 4;
        let xs = [x0, x1, x2, (x1 + x2) / 2, (x1 + x0) / 2 - span / 48];
        let ys = [
            water,
            water - h / 70,
            water - h / 45,
            horizon + h / 60,
            horizon + h / 40,
        ];
        Self {
            tall,
            horizon,
            cut,
            islands: std::array::from_fn(|i| Island {
                place: ORDER[i],
                art: art[i],
                root: roots.get(i).copied(),
                x: xs[i],
                water: ys[i],
                phase: stage(at, i),
            }),
        }
    }
}
