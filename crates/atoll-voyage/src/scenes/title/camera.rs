//! One set of landmarks, seen from the channel at dusk and from the hill at dawn.
use crate::Input;
use atoll_tide::ease::{lerp, smooth, span};

pub(crate) type Point = (i32, i32);

pub(crate) struct View {
    pub w: i32,
    pub h: i32,
    pub t: f32,
    pub dawn: bool,
    pub tall: bool,
    pub close: bool,
    pub push: f32,
    pub open: f32,
    pub horizon: i32,
    pub sun: i32,
    pub gate: Point,
    pub castle: Point,
    pub yard: Point,
    pub drift: Point,
}

pub(crate) fn mix(a: i32, b: i32, p: f32) -> i32 {
    lerp(a as f32, b as f32, p).round() as i32
}

impl View {
    pub(super) fn from_input(w: i32, h: i32, input: &Input, dawn: bool, drift: Point) -> Self {
        let t = if input.calm { 0.0 } else { input.time };
        let framed = input.side == crate::Side::Middle;
        let open = if input.calm || dawn || framed {
            1.0
        } else {
            span(t, 0.0, 3.5)
        };
        let push = if input.calm || dawn || framed {
            0.0
        } else {
            smooth(span(input.at, 0.02, 0.95))
        };
        let drift = if input.calm { (0, 0) } else { drift };
        let (dx, dy) = drift;
        let tall = w * 4 < h * 5;
        let close = h >= 338 && (tall || w >= 510);
        let rise = mix(-h / 6, 0, smooth(span(open, 0.04, 0.53)));
        let horizon = h * (if dawn { 43 } else { 53 }) / 100 + rise - mix(0, h / 9, push) + dy / 5;
        let sun = w * (if tall { 11 } else { 7 }) / 100 + dx / 5;
        let deck = h * 59 / 100 + rise;
        let (gx, gy, cx, cy, wx, wy) = if tall {
            // Stack the ring in depth: the castle clears the gate, the tree
            // and cottage come forward on the right, and the bow has sea room.
            (
                w * 36 / 100,
                deck + 7,
                w * 78 / 100,
                deck - h / 12,
                w * 95 / 100,
                deck + h / 10,
            )
        } else {
            (
                w * 24 / 100,
                deck - 3,
                w * 49 / 100,
                deck - h / 16,
                w * 75 / 100,
                deck + 3,
            )
        };
        let gate = (
            mix(gx, w / 2 - if close { 22 } else { 16 }, push) + dx / 2,
            mix(gy, h * 47 / 100, push) + dy / 2,
        );
        let castle = (
            cx + mix(0, w / 4, push) + dx / 6,
            cy + dy / 6 - mix(0, h / 8, push),
        );
        let yard = (
            wx + mix(0, w / 2, push) + dx / 2,
            wy + dy / 2 - mix(0, h / 12, push),
        );
        Self {
            w,
            h,
            t,
            dawn,
            tall,
            close,
            push,
            open,
            horizon,
            sun,
            gate,
            castle,
            yard,
            drift,
        }
    }

    pub(super) fn beacon(&self) -> Point {
        let (x, y) = self.gate;
        if self.close {
            (x - 15, y - 62)
        } else {
            (x - 10, y - 44)
        }
    }

    pub(super) fn portal(&self) -> Point {
        let (x, y) = self.gate;
        if self.close {
            (x + 23, y - 16)
        } else {
            (x + 16, y - 11)
        }
    }

    pub(super) fn boat(&self) -> Point {
        let x = self.w * (if self.tall { 60 } else { 67 }) / 100;
        (
            x + self.drift.0 + mix(0, self.w * 2 / 3, self.push),
            self.h - self.h / 14 + self.drift.1 + mix(0, self.h / 3, self.push),
        )
    }
}
