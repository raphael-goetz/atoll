//! Three cloud banks, the last stars and the sun reflected through the haze.
use super::camera::View;
use crate::art::title;
use atoll_tide::{Frame, GLOW, How, Ink, Rng, ease::wave, ink::*};

const EVENING: &[(i32, Ink)] = &[
    (0, INDIGO_6),
    (19, VIOLET_3),
    (36, VIOLET_5),
    (53, VIOLET_7),
    (68, PINK_4),
    (77, PINK_6),
    (84, PINK_7),
    (93, RED_8),
];
const MORNING: &[(i32, Ink)] = &[
    (0, VIOLET_17),
    (9, VIOLET_19),
    (40, PINK_10),
    (59, PINK_11),
    (79, RED_10),
    (91, WOOD_7),
];

pub(super) fn draw(f: &mut Frame, v: &View) {
    let (w, h) = (v.w, v.horizon);
    let stops = if v.dawn { MORNING } else { EVENING };
    f.rect(0, 0, w, h, stops[0].1);
    let mut random = Rng::new(357);
    for &(p, ink) in &stops[1..] {
        let y = h * p / 100;
        f.rect(0, y, w, h - y, ink);
        // Long, soft scallops in the bands run parallel to the distant shore.
        for x in 0..w {
            let bow = (x - w / 3).abs() * 12 / w;
            let height = bow * bow / 8 + random.range(0, 2);
            f.rect(x, y - height, 1, height, ink);
        }
    }
    if v.dawn {
        for (start, width) in [(-66, 22), (-32, 6), (-21, 12), (6, 34), (64, 8)] {
            let end = start + h;
            for x in start..start + width {
                f.line(x, h / 2, x + end - start, h, WOOD_7);
            }
        }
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
    let radius = if v.dawn { 10 } else { 13 };
    let x = v.sun;
    let y = h - if v.dawn { 5 } else { 0 };
    f.lamp(x, y, 54, 208);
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
    let base = h * 82 / 100;
    if !v.dawn {
        f.draw_with(&title::WISP, w / 3 + distance, base + 7, &how);
    }
    f.draw_with(&title::CIRRUS, w * 3 / 4 + distance, base - 10, &how);
    if v.dawn {
        f.draw_with(&title::THUNDERHEAD, w + 83 + low, base + 2, &how);
        f.draw_with(&title::WISP, w / 2 + front, base + 6, &how);
    } else {
        let x = if v.tall { w + 65 } else { w * 7 / 10 };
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
