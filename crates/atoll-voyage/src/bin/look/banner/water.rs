//! Water and light are periodic in the exported loop.
use super::{HORIZON, PERIOD, WIDTH};
use atoll_tide::{Frame, GLOW, Rng, bayer, ease::wave, ink::*};
use atoll_voyage::{
    folk,
    world::{blocks, sea, sky},
};

pub(super) fn ocean(f: &mut Frame, plate: &Frame, t: f32, inset: i32) {
    let phase = wave(t, PERIOD) + 0.36 * wave(t + 0.31, PERIOD / 3.);
    sea::Sea::default().draw(f, HORIZON, sky::DUSK, 3. + phase);
    for y in 0..119 {
        for x in 0..WIDTH {
            let ink = plate.get(x, y);
            if ink != 0 {
                f.set(x, y, ink);
                f.light(x, y, plate.light_at(x, y));
            }
        }
    }
    for (x, y, r, c) in [
        (43 + inset, 115, 5, GOLD_2),
        (87 + inset, 115, 6, SKY_9),
        (super::skyline::SUN, HORIZON, 10, GOLD_3),
        (413 - inset, 119, 4, GOLD_2),
        (445 - inset, 119, 4, GOLD_2),
    ] {
        sea::shine(f, x, y, r, 71, c, phase);
    }
    bridges(f, t, inset);
}

fn bridges(f: &mut Frame, t: f32, inset: i32) {
    let look = blocks::Look::default();
    for (x, y, n) in [(0, 126, 2), (8, 134, 3), (24, 142, 4)] {
        for i in 0..n {
            let at = x + i * 8 + inset;
            blocks::build(f, &["f", "_"], at, y, 8, &look);
            if i % 2 == 0 {
                blocks::build(f, &["l"], at, y + 6, 8, &look);
                f.rect(at - 2, y + 6, 13, 1, VIOLET_14);
            }
        }
    }
    let lawn = inset + 45;
    blocks::build(f, &["  * ", "gggg", " mc "], lawn, 151, 8, &look);
    sea::foam(f, lawn + 16, 151, 9, wave(t, PERIOD / 2.));
    let reflection = wave(t, PERIOD) * 3.;
    for d in 0..9 {
        let drift = (wave(t - d as f32 * 0.22, PERIOD / 2.) * 4.).round() as i32;
        let at = lawn + drift + reflection.round() as i32;
        if d % 3 != 2 {
            f.rect(at + 7, 152 + d, 18, 1, INDIGO_1);
        }
        f.rect(at + 10, 152 + d, 7, 1, VIOLET_8);
    }
    for x in (104 + inset..400 - inset).step_by(12) {
        let y = 95 + ((x - 241_i32).abs() / 54) * 3;
        blocks::build(f, &["fff", "___", " l "], x, y + 4, 4, &look);
        f.rect(x, y + 3, 12, 1, INDIGO_7);
    }
    for (x, y) in [(167, 101), (261, 99), (311, 101)] {
        blocks::build(f, &[" LL ", "gggg", " mm "], x, y, 4, &look);
    }
}

pub(super) fn glitter(f: &mut Frame, t: f32) {
    for i in 0..23 {
        let p = (t * 2. / PERIOD + i as f32 * 0.39).fract();
        if p > 0.26 {
            continue;
        }
        let x = 9 + (i * 79) % 465;
        let y = 151 + (i * 31) % 40;
        let r = (3. * (p * 12.).sin()).round() as i32;
        let ink = if i % 3 == 0 { GOLD_3 } else { SKY_10 };
        f.rect(x - r, y, r * 2 + 1, 1, ink | GLOW);
        f.rect(x, y - r + 1, 1, (2 * r - 1).max(0), ink | GLOW);
    }
}

// A compressed upside-down impression. Each facet has a fixed location
// but samples across and down the letter as a long swell lifts it.
pub(super) fn mirror(f: &mut Frame, word: &Frame, x: i32, y: i32, t: f32) {
    let mut random = Rng::new(401);
    for depth in 0..52 {
        let near = depth as f32 / 52.;
        let swell = wave(t - depth as f32 * 0.18, PERIOD / 2.);
        let slip = random.range(-1, 2) + (swell * (1. + near * 4.)).round() as i32;
        let mut a = 0;
        while a < word.w() {
            let run = random.range(6, 23);
            let phase = random.unit() * PERIOD;
            let crest = wave(phase + t, PERIOD / 3.);
            let row = 82 - depth * 3 / 2 + (crest * near * 4.).round() as i32;
            let offset = slip + (4. * near * crest).round() as i32;
            let open = random.unit() + crest * 0.22;
            if open > 0.13 + near * 0.72 || depth < 2 {
                let light = crest * 0.5 + 0.5 * swell + 0.3 * open - near;
                for i in a..a + run {
                    let ink = match word.get(i, row) {
                        0 => continue,
                        INDIGO_1 | INDIGO_3 | INDIGO_7 | VIOLET_3 | VIOLET_8 => INDIGO_3,
                        _ if depth < 2 => INDIGO_1,
                        _ if light > 0.85 => VIOLET_18,
                        _ if light > 0.52 => VIOLET_17,
                        _ if light > 0.04 => VIOLET_14,
                        _ if light > -0.5 => VIOLET_8,
                        _ => INDIGO_7,
                    };
                    f.set(x + i + offset, y + depth, ink);
                }
            }
            a += run;
        }
    }
    // A band of foam clings to the foot of each stem, including both
    // feet of the A. Keep the centre dark for the contact shadow.
    for i in 1..word.w() {
        if word.get(i, 82) == 0 || word.get(i - 1, 82) != 0 {
            continue;
        }
        let crest = wave(t + i as f32 * 0.26, PERIOD / 3.);
        let u = x + i;
        let w = 6 + (3. * crest).round() as i32;
        f.rect(u - w / 2, y - 1, w, 1, VIOLET_19);
        f.rect(u - 4, y, 11, 1, INDIGO_13);
        f.rect(u + 2, y + 2, w, 1, VIOLET_17);
        if crest > 0.45 {
            f.rect(u - 1, y - 2, 3, 1, SKY_10 | GLOW);
        }
    }
}

pub(super) fn lighthouse(f: &mut Frame, t: f32, inset: i32) {
    let a = std::f32::consts::TAU * t / PERIOD;
    let dx = a.cos();
    let dy = -a.sin() * 0.11;
    let reach = (dx.abs() * 153.) as i32;
    for d in 20..reach {
        let x = 43 + inset + d * if dx > 0. { 1 } else { -1 };
        let center = 47 + (d as f32 * dy).round() as i32;
        let half = 2 + d / 11;
        for y in center - half..=center + half {
            let edge = (y - center).abs() * 4 / half;
            let density = (15 - d * 14 / reach - edge).max(0) as u8;
            if bayer(x, y) < density {
                let ink = match f.get(x, y) & !GLOW {
                    VIOLET_3 | VIOLET_5 => PINK_8,
                    VIOLET_7 | PINK_4 | PINK_6 => RED_8,
                    _ => continue,
                };
                f.set(x, y, ink);
            }
        }
    }
    f.beam(
        43 + inset,
        47,
        dy.atan2(dx),
        0.14,
        (dx.abs() * 153.) as i32,
        233,
    );
    f.lamp(43 + inset, 47, 23, 215);
    f.lamp(87 + inset, 87, 24, 201);
    for y in -12..12 {
        for x in -8..8 {
            let u = (x as f32 + 0.5) / 8.;
            let v = (y as f32 + 0.5) / 12.;
            let d = u.abs().max(v.abs());
            let k = (v.atan2(u) + d * 12. + a * 3.).sin();
            let ink = if d < 0.15 || k > 0.85 {
                SKY_10
            } else if k > 0.1 {
                TEAL_3
            } else if k > -0.5 {
                SKY_9
            } else {
                SKY_6
            };
            f.set(87 + inset + x, 87 + y, ink | GLOW);
        }
    }
}

pub(super) fn boat(f: &mut Frame, t: f32, inset: i32) {
    if inset > 0 {
        let x = 400;
        let y = 158;
        sea::shine(f, x, y, 6, 18, RED_8, t);
        sea::foam(f, x, y, 13, t);
        folk::boat(f, 1, t, x, y, true);
        return;
    }
    let x = 427 + (wave(t, PERIOD) * 3.).round() as i32;
    let y = 181 + (wave(t, PERIOD / 3.) * 1.2).round() as i32;
    let clock = 2.8 + wave(t, PERIOD) * 1.8;
    let keel = y + wave(clock, 3.24).round() as i32;
    sea::foam(f, x, keel, 29, clock);
    sea::shine(f, x + 34, keel, 4, 19, GOLD_2, clock);
    for d in 0..14 {
        let slip = (wave(t + d as f32 * 0.23, PERIOD / 3.) * 5.).round() as i32;
        let left = x - 25 + slip;
        if d % 4 != 3 {
            f.rect(left, keel + d, 48 - d, 1, INDIGO_1);
        }
        f.rect(
            left + 5,
            keel + d,
            9,
            1,
            if d % 3 == 0 { RED_4 } else { PINK_3 },
        );
        f.rect(left + 24 + slip, keel + d, 14, 1, PINK_3);
    }
    for d in 0..16 {
        let crest = (wave(t + d as f32 * 0.1, PERIOD / 3.) * 3.).round() as i32;
        f.rect(x + 29 + 3 * d + crest, keel - 4 + d, 7, 1, VIOLET_14);
    }
    folk::boat(f, 6, clock, x, y, false);
}
