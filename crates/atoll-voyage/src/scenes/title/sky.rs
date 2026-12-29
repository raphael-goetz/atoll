//! Three cloud banks, the last stars and the sun reflected through the haze.
use super::camera::View;
use crate::art::title;
use atoll_tide::{
    Frame, GLOW, How, Ink, Rng, bayer,
    ease::{span, wave},
    ink::*,
};

const EVENING: &[(i32, Ink)] = &[
    (0, INDIGO_6),
    (18, VIOLET_3),
    (39, VIOLET_5),
    (58, VIOLET_7),
    (69, PINK_4),
    (77, PINK_6),
    (85, PINK_7),
    (94, RED_8),
];
const MORNING: &[(i32, Ink)] = &[(0, VIOLET_19), (43, PINK_11), (77, RED_10), (91, WOOD_7)];

pub(super) fn draw(f: &mut Frame, v: &View) {
    let (w, h) = (v.w, v.horizon);
    let stops = if v.dawn { MORNING } else { EVENING };
    f.rect(0, 0, w, h, stops[0].1);
    let mut random = Rng::new(357);
    for &(p, ink) in &stops[1..] {
        let y = h * p / 100;
        f.rect(0, y, w, h - y, ink);
        // Stagger the edge in short horizontal clusters. The top of the sky
        // stays quiet behind the heading while the light builds at the rim.
        for x in 0..w {
            let bow = (x - w / 3).abs() * 15 / w;
            let roll = (wave((x / 5) as f32 + p as f32, 35.6) * 1.6) as i32;
            let height = 2 + bow * bow / 8 + roll + random.range(0, 2);
            let top = y - height;
            f.rect(x, top, 1, height, ink);
            for d in 1..=4 {
                if bayer(x / 2, top - d) < (14 - d * 3) as u8 {
                    f.set(x, top - d, ink);
                }
            }
        }
    }
    if v.dawn {
        rays(f, v);
    } else {
        for i in 0..17 {
            let x = random.range(w * 2 / 5, w) + v.drift.0 / 5;
            let y = random.range(4, h * 2 / 3);
            let shine = wave(v.t + i as f32 * 2.7, 3.1 + random.unit() * 4.1);
            if shine > 0.78 {
                f.line(x - 1, y, x + 1, y, VIOLET_16);
                f.line(x, y - 1, x, y + 1, VIOLET_18);
            }
            if shine > -0.5 {
                f.set(x, y, if shine > 0.8 { WHITE_1 } else { VIOLET_16 });
            }
        }
    }
    clouds(f, v);
    // Narrow strands of high-altitude vapour catch the last low light.
    for i in 0..26 {
        let u = random.range(-18, w);
        let width = random.range(4, 27);
        let row = h - random.range(3, (h / 5).max(4));
        let x = u + (wave(v.t + i as f32, 41.0) * 9.) as i32;
        let ink = if v.dawn {
            WOOD_7
        } else if row < h - 12 {
            PINK_7
        } else {
            RED_8
        };
        f.rect(x, row, width, 1, ink);
        if i % 3 == 0 {
            f.rect(x + width / 3, row - 1, width / 2, 1, ink);
        }
    }
    let radius = if v.dawn { 10 } else { 13 };
    let x = v.sun;
    let y = h - if v.dawn { 5 } else { 0 };
    f.lamp(x, y, if v.dawn { 78 } else { 63 }, 216);
    for row in y - radius..h {
        let half = (radius * radius - (row - y) * (row - y)).isqrt();
        f.rect(
            x - half,
            row,
            2 * half + 1,
            1,
            if v.dawn { GOLD_3 } else { WOOD_8 } | GLOW,
        );
    }
    for i in 0..12 {
        let py = y - radius + 1 + random.range(0, radius + 2);
        let px = x + random.range(-37, 28);
        let width = random.range(4, 17);
        if (px - x).abs() > radius || i % 3 == 0 {
            f.rect(px, py, width, 1, if v.dawn { WOOD_8 } else { WOOD_5 });
        }
    }
}

fn rays(f: &mut Frame, v: &View) {
    let h = v.horizon;
    for (offset, width, reach) in [
        (-58, 24, 0.42),
        (-21, 7, 0.57),
        (-6, 13, 0.51),
        (18, 26, 0.48),
        (64, 8, 0.62),
    ] {
        let start = (h as f32 * reach) as i32;
        let end = (v.sun + offset + h * 2 / 3).max(1);
        for y in start..h {
            let p = span(y as f32, start as f32, h as f32);
            let x = (end as f32 * p) as i32 + offset;
            let n = (width as f32 * (0.5 + p)) as i32;
            let strength = (p.min(1. - p) * 190.) as u8;
            for u in x.max(0)..(x + n).min(v.w) {
                f.light(u, y, strength);
            }
        }
    }
}

fn clouds(f: &mut Frame, v: &View) {
    let (w, h) = (v.w, v.horizon);
    let mut colour = std::array::from_fn(|i| i as Ink);
    if v.dawn {
        for (shade, lit) in [
            (PINK_4, VIOLET_18),
            (PINK_6, PINK_10),
            (PINK_7, PINK_11),
            (RED_8, RED_10),
            (WOOD_5, WOOD_7),
            (WOOD_8, GOLD_3),
        ] {
            colour[shade as usize] = lit;
        }
    }
    let how = How {
        swap: Some(&colour),
        ..How::default()
    };
    let drift = |period, amplitude| (wave(v.t, period) * amplitude) as i32 + v.drift.0 / 5;
    let distance = drift(56.7, 10.0);
    let low = drift(34.1, 13.0);
    let front = drift(23.8, 11.0);
    let base = h * 81 / 100;
    if !v.dawn {
        f.draw_with(&title::WISP, w / 3 + distance, base + 7, &how);
    }
    f.draw_with(&title::CIRRUS, w * 3 / 4 + distance, base - 4, &how);
    if v.dawn {
        f.draw_with(&title::THUNDERHEAD, w + 49 + low, base + 1, &how);
        f.draw_with(&title::WISP, w / 2 + front, base + 6, &how);
    } else {
        let x = if v.tall { w + 40 } else { w * 7 / 10 };
        f.draw_with(&title::THUNDERHEAD, x + low, base, &how);
    }
    f.draw_with(&title::WISP, w - 25 + front, base + 2, &how);
    f.draw_with(
        &title::WISP,
        front - 6,
        base + 7,
        &How { flip: true, ..how },
    );
}
