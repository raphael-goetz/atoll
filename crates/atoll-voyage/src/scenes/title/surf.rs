//! The surface is a near plane. A few rivulets stay on the lens after it clears.
use super::camera::{View, mix};
use crate::{art::folk, world::fx};
use atoll_tide::{
    Frame, GLOW, How, Rng,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn level(v: &View, at: f32) -> i32 {
    let enter = smooth(span(v.open, 0.0, 0.49));
    let leave = smooth(span(at, 0.63, 1.0));
    mix(-30, v.h + 30, enter.min(1.0 - leave))
}

pub(super) fn draw(f: &mut Frame, v: &View, water: i32) {
    if water < v.h + 21 {
        below(f, v, water);
        curl(f, v, water);
    }
    if v.open < 0.92 && v.open > 0.09 {
        rivulets(f, v, water);
    }
}

fn below(f: &mut Frame, v: &View, water: i32) {
    // Refraction separates the sunlight into fans, each anchored to a crest.
    // Paint in horizontal runs; the whole lower half is usually a single ink.
    let mut random = Rng::new(72);
    let lamp = v.w * 71 / 100;
    let colours = [
        BLUE_18, BLUE_15, BLUE_13, BLUE_10, BLUE_8, BLUE_6, BLUE_4, BLUE_3, BLUE_2,
    ];
    let length = v.h.max(245);
    for d in 18..v.h - water {
        let y = water + d;
        let phase = v.t * 1.1 + d as f32 * 0.078;
        let tone = (((d + random.range(-3, 4)) * 9 / length) as usize).min(8);
        f.row(y).fill(colours[tone]);
        if d >= length {
            continue;
        }
        let bend = (phase.sin() * 1.5) as i32;
        for (u, width) in [
            (-172, 11),
            (-113, 21),
            (-80, 6),
            (-39, 12),
            (-16, 29),
            (25, 6),
            (52, 21),
            (103, 8),
        ] {
            let beam =
                lamp + u + u * d / 149 + bend + (wave(v.t + u as f32, 6.1) * d as f32 / 20.) as i32;
            let reach = length * (66 + (u + 180) % 33) / 100;
            if d >= reach {
                continue;
            }
            let taper = 1. - smooth(span(d as f32, reach as f32 * 0.49, reach as f32));
            let width = ((width + width * d / 172) as f32 * taper) as i32;
            let tint = if tone == 0 {
                BLUE_18
            } else {
                colours[tone - 1]
            };
            f.rect(beam, y, width, 1, tint);
            if d < 67 {
                f.rect(beam, y, width / 3, 1, BLUE_18);
            }
        }
    }
    // Glints on the underside of the swells over the shoal.
    for i in 0..156 {
        let x = lamp + random.range(-135, 122) + (wave(v.t + i as f32, 3.8) * 7.) as i32;
        let depth = random.range(22, 58) - (x - lamp).abs() / 9;
        let width = random.range(2, 18);
        if depth > 20 {
            let ink = if depth < 38 && i % 4 == 0 {
                SKY_10
            } else if depth < 43 {
                SKY_8
            } else {
                BLUE_18
            };
            f.rect(x, water + depth, width, 1, ink);
        }
    }
    for i in 0..67 {
        let x = random.range(0, v.w);
        let y = water + 24 + (random.range(0, v.h) - (v.t * 17.0) as i32).rem_euclid(v.h);
        fx::bubble(
            f,
            x,
            y,
            if i < 17 { i % 3 } else { 0 },
            if i < 17 { SKY_8 } else { BLUE_15 },
        );
    }
    for i in 0..13 {
        let x =
            (v.w * 2 / 3 + random.range(-66, 91) + (v.t * 19.) as i32).rem_euclid(v.w + 24) - 12;
        let y = water + v.h / 2 + random.range(-13, 15) + (wave(v.t + i as f32, 3.8) * 4.) as i32;
        let fish = folk::ANIMAL_FISH.at((v.t * 6.0 + i as f32) as usize % 4);
        f.draw_with(
            fish,
            x,
            y,
            &How {
                solid: Some(if i % 3 == 0 { BLUE_3 } else { INDIGO_4 }),
                ..How::default()
            },
        );
        f.rect(x - 1, y - 4, 3, 1, BLUE_15);
    }
}

fn curl(f: &mut Frame, v: &View, water: i32) {
    let mut random = Rng::new(180);
    let peel = wave(v.open.min(0.49), 0.98) * 9.;
    for x in 0..v.w {
        let phase = x as f32 * 0.041;
        let side = (x * 2 - v.w).abs() as f32 / v.w as f32;
        let crest = wave(v.t + phase * 0.35, 2.4) * 6.0
            + wave(v.t - phase, 3.8) * 3.0
            + wave(v.t + phase * 1.3, 1.3) * 1.5
            + peel * (0.62 - side);
        let y = water + crest.round() as i32;
        let swell = (wave(v.t - phase, 1.7) * 3.).round() as i32;
        let bottom = water + 28 + swell;
        f.rect(x, y, 1, bottom - y, BLUE_15);
        f.rect(x, y, 1, 13 + swell, BLUE_18);
        f.rect(x, y, 1, 6 + swell, SKY_8);
        f.rect(x, y, 1, 2 + random.range(0, 2), SKY_9);
        if crest < 5.0 {
            f.set(x, y, SKY_10 | GLOW);
        }
        if swell > 0 {
            f.set(x, y + 3, TEAL_3 | GLOW);
        }
        if random.range(0, 7) == 0 {
            f.set(x, y - 2, SKY_9);
        }
        if random.range(0, 9) == 0 {
            f.set(x, y + 7, WHITE_3 | GLOW);
        }
    }
    for i in 0..55 {
        let x = random.range(0, v.w);
        let y = water + random.range(18, 53) + (wave(v.t + i as f32, 1.7) * 3.) as i32;
        let width = random.range(2, 18);
        f.rect(x, y, width, 1, if y < water + 29 { SKY_8 } else { BLUE_15 });
        if i % 4 == 0 {
            f.rect(x + 2, y, 3, 1, SKY_9);
        }
    }
}

fn rivulets(f: &mut Frame, v: &View, water: i32) {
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
        if y >= water - 10 {
            continue;
        }
        let r = 1 + i % 3;
        let length = (age * 6.0 * r as f32) as i32;
        f.rect(x, y - length, 1, length, VIOLET_16);
        f.disc(x, y, r, BLUE_13);
        f.disc(x, y - 1, r - 1, SKY_8);
        f.set(x - 1, y - 1, SKY_10 | GLOW);
        f.set(x, y + r, BLUE_18);
    }
}
