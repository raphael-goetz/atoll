//! The same three foreground landmarks and two distant islets in every frame.

use super::plans::{LARGE, MEDIUM, Plan, SMALL};
use atoll_tide::ease::{smooth, span};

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
pub(super) const IGNITION: f32 = 0.81;

// At the midpoint the gate is open, the lighthouse rock is shedding water
// and the arena is pushing up a swell. The two far builds overlap at the end.
const LIFTS: [(f32, f32); 5] = [
    (0.12, 0.335),
    (0.23, 0.69),
    (0.445, 0.69),
    (0.515, 0.745),
    (0.59, 0.8),
];

pub(super) fn stage(at: f32, index: usize) -> f32 {
    let (a, b) = LIFTS[index];
    span(at, a, b)
}

pub(super) fn risen(at: f32) -> usize {
    (0..5).take_while(|&i| stage(at, i) >= IGNITION).count()
}

#[derive(Clone, Copy)]
pub(super) struct Island {
    pub(super) place: Place,
    pub(super) plan: Plan,
    pub(super) size: i32,
    pub(super) x: i32,
    pub(super) water: i32,
    pub(super) phase: f32,
}

impl Island {
    pub(super) fn width(self) -> i32 {
        self.plan.columns() * self.size
    }
    pub(super) fn left(self) -> i32 {
        self.x - self.width() / 2
    }
    pub(super) fn far(self) -> bool {
        matches!(self.place, Store | Workshop)
    }
    pub(super) fn cliff(self) -> i32 {
        self.plan.cliff.len() as i32 * self.size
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
        self.grass() - self.plan.roof.len() as i32 * self.size
    }

    pub(super) fn lit(self) -> bool {
        self.phase >= IGNITION
    }

    pub(super) fn light(self) -> f32 {
        smooth(span(self.phase, IGNITION, 0.87))
    }
}

pub(super) struct Layout {
    pub(super) horizon: i32,
    pub(super) cut: i32,
    pub(super) islands: [Island; 5],
}

impl Layout {
    pub(super) fn new(w: i32, h: i32, at: f32) -> Self {
        // With less than fourteen cells across, frame the whole group from
        // farther away. No art is resampled between native tile sizes.
        let size = if w < 120 || h < 104 { 4 } else { 8 };
        let cols = w / size;
        let rows = h / size;
        let plans = if cols >= 40 && rows >= 23 {
            LARGE
        } else if cols >= 23 && rows >= 18 {
            MEDIUM
        } else {
            SMALL
        };
        let margin =
            ((cols - plans[..3].iter().map(|plan| plan.columns()).sum::<i32>()) / 6).max(1);
        let x2 = margin * size + plans[2].columns() * size / 2;
        let x0 = (cols - margin) * size - plans[0].columns() * size / 2;
        let x1 = ((x2 + x0) - (plans[0].columns() - plans[2].columns()) * size / 2) / 2;
        // Centre distant roofs in the gaps between the cliffs. Their centres
        // are asymmetric because the gate occupies a wider plot than the tower.
        let gap = |left: i32, a: usize, right: i32, b: usize| {
            (left + plans[a].columns() * size / 2 + right - plans[b].columns() * size / 2) / 2
        };
        let xs = [x0, x1, x2, gap(x2, 2, x1, 1), gap(x1, 1, x0, 0)];
        let water = (h * 65 / 100 + size / 2) / size * size;
        let cut = water + ((h * 8 / 100 + 2) / 4 * 4).max(8);
        let tilt = smooth(span(at, 0.38, 0.51));
        let compact = cols <= 25;
        let depth = if compact { 0.225 } else { 0.14 };
        let horizon = (h as f32 * (0.565 - tilt * depth)).round() as i32;
        let far_y = (h * if compact { 37 } else { 46 } / 100 + 2) / 4 * 4;
        let ys = [water, water, water, far_y, far_y + 4];
        Self {
            horizon,
            cut,
            islands: std::array::from_fn(|i| {
                let size = if i < 3 { size } else { 4 };
                let half = plans[i].columns() * size / 2;
                let left = (xs[i] - half + size / 2) / size * size;
                Island {
                    place: ORDER[i],
                    plan: plans[i],
                    size,
                    x: left + half,
                    water: ys[i],
                    phase: stage(at, i),
                }
            }),
        }
    }
}
