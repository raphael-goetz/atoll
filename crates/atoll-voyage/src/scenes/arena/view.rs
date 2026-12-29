//! Camera and the four depth planes, from the sky to the flying pennant.

use crate::{
    Input, Side,
    art::arena::CLOUD,
    world::{sea, sky},
};
use atoll_tide::{Frame, How, Rng, bayer, ease, ink::*};

use super::{Arena, grounds, players, signage, stage::EDGE};

pub(super) struct View {
    pub mid: i32,
    pub floor: i32,
    pub scale: f32,
    pub clock: f32,
    pub exit: f32,
    pub pan: i32,
    pub top: i32,
    pub narrow: bool,
}

impl View {
    pub(super) fn new(w: i32, h: i32, input: &Input<'_>, follow: f32) -> Self {
        let narrow = w < 360;
        let (mid, width) = match input.side {
            Side::Left if !narrow => (w * 69 / 100, w * 62 / 100),
            Side::Right if !narrow => (w * 31 / 100, w * 62 / 100),
            _ => (w / 2, w),
        };
        let half = if narrow {
            130
        } else {
            (width / 2 - 64).clamp(85, 233)
        };
        let scale = half as f32 / EDGE;
        let entry = if input.calm {
            0.0
        } else {
            1. - ease::smooth(input.at / 0.15)
        };
        let exit = if input.calm {
            0.0
        } else {
            ease::smooth(ease::span(input.at, 0.88, 1.0))
        };
        let focus = if narrow {
            (follow * scale).clamp(-86., 86.)
        } else {
            0.0
        };
        let pan = ease::lerp(focus, (half + 71) as f32, exit).round() as i32;
        let floor = if narrow { h * 68 / 100 } else { h * 62 / 100 };
        let top = if narrow {
            (h * 44 / 100).min(floor - 105)
        } else {
            (h * 29 / 100).min(floor - 82)
        };
        let shift = (h as f32 * exit * 0.17 - entry * (floor + 17) as f32).round() as i32;
        Self {
            mid,
            floor: floor + shift,
            scale,
            exit,
            pan,
            narrow,
            clock: if input.calm { 0.0 } else { input.time },
            top: top + shift,
        }
    }

    pub(super) fn x(&self, x: f32) -> i32 {
        self.mid - self.pan + (x * self.scale).round() as i32
    }

    pub(super) fn y(&self, y: f32) -> i32 {
        self.floor - y.round() as i32
    }
}

impl Arena {
    pub(super) fn paint(&self, f: &mut Frame, input: &Input<'_>) {
        let v = View::new(f.w(), f.h(), input, self.follow);
        self.sky(f, &v);
        grounds::stage(f, &v, self);
        signage::score(f, &v, self);
        players::draw(f, &v, self);
        if v.exit > 0.0 {
            let y = v.floor - 58 - (v.exit * 80.0) as i32;
            let x = v.x(EDGE) + (v.exit * (if v.narrow { 133.0 } else { 191.0 })) as i32;
            grounds::pennant(f, x, y, -1, 1, v.clock);
        }
    }

    fn sky(&self, f: &mut Frame, v: &View) {
        f.clear(BLUE_3);
        let water = v.floor + 43;
        sky::gradient(f, water, sky::NIGHT);
        sky::stars(f, water, sky::NIGHT, v.clock);
        let moon_x = v.mid + if v.narrow { 58 } else { (v.scale * 72.) as i32 } - v.pan / 9;
        let moon_y = v.top - if v.narrow { 36 } else { 31 };
        let r = if v.narrow { 13 } else { 16 };
        for (extra, ink) in [(9, INDIGO_4), (5, INDIGO_6), (2, INDIGO_8)] {
            f.disc(moon_x, moon_y, r + extra, ink);
        }
        sky::moon(f, moon_x, moon_y, r);
        let bank = v.floor - if v.narrow { 55 } else { 52 };
        let drift = (ease::wave(v.clock, 42.0) * 11.) as i32;
        let center = v.mid - v.pan / 4;
        f.rect(0, bank - 4, f.w(), water - bank + 4, INDIGO_9);
        for i in -3..=3 {
            let x = center + i * 104 - (ease::wave(v.clock, 57.) * 5.) as i32;
            sky::cloud(
                f,
                x,
                bank + 1,
                if i == 0 { 0 } else { 1 },
                sky::NIGHT,
                i % 2 == 0,
            );
        }
        for dir in [-1, 1] {
            let offset = if v.narrow {
                64
            } else if dir < 0 {
                74
            } else {
                118
            };
            let x = center + dir * offset + drift;
            let y = bank - dir * 3;
            f.draw_with(
                &CLOUD,
                x,
                y,
                &How {
                    flip: dir < 0,
                    ..How::default()
                },
            );
        }
        let edge = (v.mid - f.w() / 2).abs() * 2;
        if edge > 0 {
            // Let the sky fall into shade where the page has a column of type.
            for y in 0..water.min(f.h()) {
                for u in 0..edge + 32 {
                    if u < edge || bayer(u, y) as i32 * 2 > u - edge {
                        let x = if v.mid > f.w() / 2 { u } else { f.w() - 1 - u };
                        f.set(x, y, if y < bank { BLUE_3 } else { BLUE_4 });
                    }
                }
            }
        }
        headlands(f, v, water);
        self.sea.draw(f, water, sky::NIGHT, v.clock);
        sea::glitter(f, moon_x, water, 19, GOLD_2, v.clock);
        self.sea.rings(f);
    }
}

// Two further headlands make the air between the islands and water legible.
fn headlands(f: &mut Frame, v: &View, water: i32) {
    let mut rng = Rng::new(0xacc5);
    for i in -5..=5 {
        let x = v.mid + i * 82 + rng.range(-10, 16) - v.pan / 3;
        let ridge = rng.range(3, 14);
        let w = rng.range(23, 64);
        for dx in -w..=w {
            let h = ridge - (dx.abs() * ridge / w);
            f.rect(x + dx, water - h, 1, h, INDIGO_8);
        }
        for _ in 0..5 {
            let u = x + rng.range(-w / 2, w / 2);
            let height = ridge + rng.range(-4, 3);
            f.rect(u, water - height, rng.range(3, 10), height, INDIGO_8);
        }
    }
}
