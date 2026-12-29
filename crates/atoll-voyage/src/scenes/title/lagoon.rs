//! Shallow violet water. Long low swells break into shorter, brighter runs of colour.
use super::camera::{Point, View};
use atoll_tide::{
    Frame, GLOW, Rng,
    ease::{span, wave},
    ink::*,
};

#[derive(Clone, Copy)]
pub(super) enum Light {
    Sun,
    Lamp,
    Gate,
}

pub(super) fn shine(f: &mut Frame, v: &View, origin: Point, width: i32, length: i32, light: Light) {
    let (x, y) = origin;
    if length <= 0 {
        return;
    }
    let tones = match (light, v.dawn) {
        (Light::Gate, _) => [BLUE_13, SKY_8, SKY_9, TEAL_3, SKY_10],
        (Light::Sun, true) => [RED_10, WOOD_7, WOOD_8, GOLD_3, WHITE_2],
        (Light::Lamp, true) => [PINK_10, RED_10, WOOD_7, WOOD_8, GOLD_3],
        _ => [PINK_6, PINK_7, RED_8, WOOD_5, WOOD_8],
    };
    let sunlight = matches!(light, Light::Sun);
    for i in 0..length.min(v.h - y) {
        // A disappearing glint mustn't change the random phase of the next row.
        let mut random = Rng::new(43 + width as u32 + i as u32 * 371);
        let p = i as f32 / length as f32;
        let phase = v.t + i as f32 * 0.37;
        let crest = wave(phase, 2.9) * 0.45
            + wave(phase * 0.5 + i as f32, 6.4) * 0.35
            + random.unit() * 0.5;
        let spread = if sunlight { 1.0 + p } else { 1.0 - p * 0.7 };
        let radius = (width as f32 * (0.66 + crest * 0.38) * spread) as i32;
        let dx =
            random.range(-width, width) * 2 / 5 + (wave(phase, 4.7) * width as f32 * 0.43) as i32;
        let cx = x + dx + if sunlight { i / 10 } else { 0 };
        let intensity = if sunlight {
            3.3 + crest
        } else {
            3.4 - 2.3 * p + crest
        };
        if !sunlight && crest < p - 0.8 {
            continue;
        }
        for j in 0..3 {
            let tone = (intensity + j as f32 - 1.6).clamp(0., 4.) as usize;
            let half = radius * (4 - j * 2) / 3 + random.range(0, (radius / 3).max(2));
            f.rect(cx - half, y + i, 2 * half + 1, 1, tones[tone] | GLOW);
        }
        if crest > 0.87 {
            f.set(cx, y + i, tones[4] | GLOW);
        }
    }
}

pub(super) fn mirror(f: &mut Frame, v: &View, (x, y): Point, width: i32, depth: i32) {
    if x < -width || x > v.w + width {
        return;
    }
    let dark = if v.dawn { VIOLET_14 } else { INDIGO_3 };
    let mid = if v.dawn { VIOLET_17 } else { INDIGO_7 };
    let bright = if v.dawn { PINK_10 } else { VIOLET_11 };
    let mut random = Rng::new(3987);
    for i in 0..depth.min(v.h - y) {
        let p = span(i as f32, 0., depth as f32);
        let phase = v.t + i as f32 * 0.21;
        let drift = (wave(phase, 2.3) * (1.0 + 4.0 * p)) as i32;
        let shift = drift + random.range(-2, 3);
        let source = y - 1 - i;
        let mut u = -width / 2;
        while u < width / 2 {
            let run = random.range(2, 9);
            let opacity = random.unit() + wave(phase + u as f32 * 0.06, 3.8) * 0.16;
            if opacity > p * 0.9 {
                let ink = match f.get(x + u, source) & !GLOW {
                    GOLD_2 | GOLD_3 | PINK_9 | PINK_10 | WOOD_7 | WOOD_8 | LEAF_7 | LEAF_8 => {
                        bright
                    }
                    WHITE_1 | WHITE_2 | VIOLET_19 if opacity > 0.63 => {
                        if v.dawn {
                            PINK_11
                        } else {
                            VIOLET_14
                        }
                    }
                    BLUE_13 | BLUE_18 | SKY_10 if opacity > 0.54 => {
                        if v.dawn {
                            INDIGO_14
                        } else {
                            BLUE_13
                        }
                    }
                    WOOD_3 | RED_3 | RED_4 | ORANGE_2 if opacity > 0.70 => {
                        if v.dawn {
                            PINK_9
                        } else {
                            PINK_4
                        }
                    }
                    VIOLET_1 | VIOLET_2 | INDIGO_1..=INDIGO_6 | SKY_1 | PINK_1 | STONE_3 => dark,
                    _ if opacity > 0.68 => mid,
                    _ => dark,
                };
                f.rect(x + u + shift, y + i, run.min(width / 2 - u), 1, ink);
            }
            u += run;
        }
    }
}

// Little flat facets pass through the reflected sun. Stagger the peaks so a
// change of camera never triggers a simultaneous flash across the water.
pub(super) fn glitter(f: &mut Frame, v: &View) {
    let n = if v.small() {
        7
    } else if v.wide() {
        18
    } else {
        11
    };
    let band = (v.h - v.horizon).max(1);
    let half = if v.small() {
        7
    } else if v.wide() {
        22
    } else {
        13
    };
    let mut random = Rng::new(749);
    for i in 0..n {
        let age = (v.t * 0.45 + random.unit()).fract();
        let phase = v.t + 2.7 * i as f32;
        let y = random.range(0, band);
        let x = v.sun + y / 10 + random.range(-half, half) + (wave(phase, 3.8) * 4.) as i32;
        let y = v.horizon + y + (age * 3.).round() as i32;
        let strength = wave(age, 2.).powi(5);
        let width = (strength * (3. + random.unit() * 4.)).round() as i32;
        if width > 0 {
            f.rect(x - width, y, 2 * width, 1, GOLD_3 | GLOW);
            if strength > 0.86 {
                f.rect(x, y - 1, 1, 3, WHITE_2 | GLOW);
                f.rect(x - 1, y, 3, 1, WHITE_2 | GLOW);
            }
        }
    }
}
