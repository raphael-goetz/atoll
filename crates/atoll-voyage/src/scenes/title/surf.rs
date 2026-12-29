//! The surface is a near plane. A few rivulets stay on the lens after it clears.
use super::camera::{View, mix};
use atoll_tide::{
    Frame, GLOW, Rng,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn draw(f: &mut Frame, v: &View, at: f32) {
    let enter = smooth(span(v.open, 0.0, 0.49));
    let leave = smooth(span(at, 0.63, 1.0));
    if enter < 1.0 || leave > 0.0 {
        let water = mix(-26, v.h + 27, enter.min(1.0 - leave));
        let mut random = Rng::new(72);
        for x in 0..v.w {
            let phase = x as f32 * 0.041;
            let crest = wave(v.t + phase * 0.35, 2.4) * 7.0
                + wave(v.t - phase, 3.8) * 4.0
                + wave(v.t + phase * 1.3, 1.3) * 1.5;
            let y = water + crest.round() as i32;
            f.rect(x, y, 1, v.h - y, INDIGO_4);
            for (depth, ink) in [(0, BLUE_13), (12, BLUE_10), (41, BLUE_8), (90, INDIGO_4)] {
                let top =
                    y + depth + ((phase + depth as f32 + v.t).sin() * depth as f32 * 0.21) as i32;
                f.rect(x, top, 1, v.h - top, ink);
            }
            f.rect(x, y, 1, 3, SKY_8);
            f.rect(x, y + 3, 1, 2, BLUE_18);
            if crest < 4.0 {
                f.set(x, y, SKY_10 | GLOW);
            }
            if random.range(0, 5) == 0 {
                f.set(x, y - 2, SKY_9);
            }
        }
        for i in 0..32 {
            let x = random.range(0, v.w);
            let y = water + 13 + (random.range(0, v.h) - (v.t * 17.0) as i32).rem_euclid(v.h);
            let r = if i % 3 == 0 { 2 } else { 1 };
            if y > water + 19 {
                crate::world::fx::bubble(f, x, y, r, SKY_8);
            }
        }
    }
    if v.open < 0.92 && v.open > 0.09 {
        let mut random = Rng::new(102);
        for i in 0..18 {
            let x = random.range(2, v.w - 2);
            let start = random.range(5, v.h * 2 / 3);
            let age = span(
                v.open,
                0.06 + random.unit() * 0.32,
                0.63 + random.unit() * 0.29,
            );
            if age <= 0.0 || age >= 1.0 {
                continue;
            }
            let y = start + (age * age * v.h as f32) as i32;
            let r = 1 + i % 3;
            f.rect(x, y - 4 * r, 1, 4 * r, BLUE_18);
            f.disc(x, y, r, SKY_8);
            f.set(x - 1, y - 1, SKY_10);
            f.set(x, y + r, BLUE_13);
        }
    }
}
