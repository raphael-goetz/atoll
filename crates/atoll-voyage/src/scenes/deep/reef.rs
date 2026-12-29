//! The surface and the sand move at different speeds during the dive.

use super::View;
use crate::art::deep::{ANCHOR, FAN, FURNACE, GARDEN, LAYER_SAND, LAYER_SUN, PEARL, TURTLE};
use atoll_tide::{Frame, GLOW, How, Ink, Rng, Sprite, ease::wave, ink::*};

// Continue the edges in the widest viewports. Copy the uninterrupted center
// of each scanline in one go, including on the narrow phone view.
fn band(dst: &mut [Ink], sprite: &Sprite, center: i32, y: i32) {
    let w = sprite.w() as usize;
    let src = &sprite.pixels()[y as usize * w..][..w];
    let left = center - w as i32 / 2;
    let a = left.clamp(0, dst.len() as i32) as usize;
    let b = (left + w as i32).clamp(0, dst.len() as i32) as usize;
    let start = (a as i32 - left) as usize;
    if b > a {
        dst[a..b].copy_from_slice(&src[start..start + b - a]);
    }
    for (i, p) in dst[..a].iter_mut().rev().enumerate() {
        *p = src[i % w];
    }
    for (i, p) in dst[b..].iter_mut().enumerate() {
        *p = src[w - 1 - i % w];
    }
}

fn water(frame: &mut Frame, v: &View) {
    frame.clear(BLUE_10);
    let t = v.t;
    let sun = (v.w * if v.tall { 0.5 } else { 0.59 }) as i32;
    let offset = (v.compare * 29.0 + (1.0 - v.surface) * (10.0 + wave(t, 6.1) * 2.0)) as i32;
    for y in offset..LAYER_SUN.h() {
        let f = y as f32;
        let shift = if y < 38 {
            4.0 * wave(t + f * 0.15, 3.8) + 2.5 * wave(t + f * 0.37, 2.1)
        } else {
            4.0 * wave(t + f * 0.018, 7.9) + f * 0.048 * wave(t, 11.3)
        };
        band(
            frame.row(y - offset),
            &LAYER_SUN,
            sun + shift.round() as i32,
            y,
        );
    }
    let sand_y = v.pearl.y.round() as i32 - 82;
    for y in 0..LAYER_SAND.h() {
        let line = sand_y + y;
        if line < 0 || line >= frame.h() {
            continue;
        }
        band(
            frame.row(line),
            &LAYER_SAND,
            (v.w * 0.5 - 24.0 * v.compare) as i32,
            y,
        );
    }
    // A lower point of view reveals another strip of sand at our feet.
    for y in sand_y + LAYER_SAND.h()..frame.h() {
        band(
            frame.row(y),
            &LAYER_SAND,
            v.w as i32 / 2,
            LAYER_SAND.h() - 1 - (y - sand_y - LAYER_SAND.h()),
        );
    }
    let mut rng = Rng::new(394);
    for _ in 0..54 {
        let phase = rng.unit() * 8.0;
        let shape = wave(t + phase, 5.1);
        let x = rng.range(0, frame.w()) + (shape * 8.0) as i32;
        let y = sand_y + rng.range(63, 102);
        let w = (rng.range(4, 17) as f32 * (0.6 + shape * 0.45)) as i32;
        if shape > 0.0 {
            frame.rect(x, y, w, 1, if shape > 0.85 { GOLD_3 } else { WOOD_8 });
            frame.rect(x + w - 2, y - 1, w / 2, 1, WOOD_8);
        }
    }
}

fn bubble(frame: &mut Frame, x: i32, y: i32, r: i32, warm: bool) {
    let (dark, rim, glint) = if warm {
        (PINK_5, RED_8, WOOD_8)
    } else {
        (BLUE_15, SKY_8, SKY_10)
    };
    if r < 2 {
        frame.set(x, y, rim);
        frame.set(x, y - 1, glint);
        return;
    }
    let half = (r / 2).max(1);
    frame.line(x - half, y - r, x + half, y - r, rim);
    frame.line(x - r, y - half, x - r, y + half, rim);
    frame.line(x - half, y + r, x + half, y + r, dark);
    frame.line(x + r, y - half, x + r, y + half, rim);
    frame.rect(x - half, y - r, half + 1, 1, glint | GLOW);
    frame.set(x - r, y - half, glint);
    frame.set(x + half, y + r - 1, rim);
    if r >= 3 {
        for (dx, dy, ink) in [(-1, -1, glint), (1, -1, rim), (-1, 1, dark), (1, 1, rim)] {
            frame.set(x + dx * (r - 1), y + dy * (r - 1), ink);
        }
    }
}

fn plankton(frame: &mut Frame, v: &View) {
    let mut rng = Rng::new(6751);
    let count = (v.w * v.h / 1550.0) as usize;
    for i in 0..count {
        let phase = rng.unit() * 22.0;
        let x = (rng.unit() * v.w + 6.0 * wave(v.t + phase, 7.1)) as i32;
        let y = (rng.unit() * v.h - v.t * rng.range(1, 6) as f32).rem_euclid(v.h) as i32;
        let light = wave(v.t + phase, 3.5);
        if light > 0.92 && i % 5 == 1 {
            frame.rect(x - 1, y, 3, 1, SKY_8);
            frame.rect(x, y - 1, 1, 3, SKY_8);
            frame.set(x, y, SKY_10 | GLOW);
        } else if light > 0.12 {
            frame.set(x, y, if i % 3 == 0 { SKY_8 } else { BLUE_15 });
        }
    }
}

fn kelp(frame: &mut Frame, x: i32, y: i32, h: i32, t: f32, inks: [Ink; 3]) {
    for k in 0..3 {
        let length = h * (4 - k) / 4;
        for j in 0..length {
            let f = j as f32 / length as f32;
            let phase = t + 0.33 * k as f32 + x as f32 * 0.023;
            let lean = wave(phase, 5.1) * f * 4.0;
            let wavelet = wave(phase + f * 5.3, 4.2) * (1.0 + f * 2.0);
            let u = x + 6 * k + (lean + wavelet).round() as i32;
            let thick = if f > 0.94 {
                2
            } else if f > 0.75 {
                4
            } else {
                5
            };
            frame.rect(u, y - j, thick, 1, inks[0]);
            frame.rect(u + 1, y - j, thick / 2, 1, inks[1]);
            if f > 0.48 {
                frame.set(u + 1, y - j, inks[2]);
            }
        }
    }
}

pub(super) fn turtle(frame: &mut Frame, v: &View) {
    // One long traverse, with a slow recovery and a quick downstroke.
    let travel = if v.tall {
        (v.at - 0.123) / 0.341
    } else {
        (v.at - 0.09) / 0.67
    };
    let x = (v.w + 27.0 - (v.w + 54.0) * travel.clamp(0.0, 1.0)) as i32;
    let bed = v.pearl.y as i32;
    let y = bed - 41 + (wave(v.t, 5.7) * 3.0 + wave(v.at, 0.5) * 5.0) as i32;
    let y = if v.size.y < 105.0 {
        bed - 15
    } else {
        y - (33.0 * ((x as f32 - v.pearl.x).abs() / v.w * 2.0).min(1.0).powi(4)) as i32
    };
    let fin = [0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 4, 3, 2, 1];
    let pose = fin[(v.t * 7.0) as usize % fin.len()];
    let sprite = TURTLE.at(pose);
    if (!v.tall && x < (v.w * 0.39) as i32) || v.size.y < 105.0 {
        // The turtle dives behind the far ledges as it leaves the light.
        let mut blue = [BLUE_9; 256];
        for ink in [GOLD_2, GOLD_3, WOOD_8, ORANGE_3] {
            blue[ink as usize] = BLUE_17;
        }
        for ink in [LEAF_6, LEAF_7, ORANGE_2] {
            blue[ink as usize] = SKY_4;
        }
        for ink in [RED_4, RED_5, RED_6, RED_7] {
            blue[ink as usize] = BLUE_13;
        }
        frame.draw_with(
            sprite,
            x,
            y,
            &How {
                swap: Some(&blue),
                ..How::default()
            },
        );
    } else {
        frame.draw(sprite, x, y);
    }
}

fn wildlife(frame: &mut Frame, v: &View) {
    let bed = v.pearl.y as i32;
    for i in 0..6 {
        let left = i < 3;
        let a = i % 3;
        let phase = v.t + i as f32 * 0.38;
        let swim = wave(phase, 11.2);
        let dir = if left { 1 } else { -1 };
        let u = if left { 0 } else { frame.w() } + dir * (45 + 11 * a + (swim * 31.0) as i32);
        let y = bed - 48 - 6 * a + (wave(phase, 2.9) * 3.0) as i32;
        let d = if wave(phase + 2.8, 11.2) > 0.0 {
            dir
        } else {
            -dir
        };
        frame.rect(u - 3, y - 1, 6, 3, ORANGE_3);
        frame.rect(u - 2, y - 2, 4, 2, GOLD_2);
        frame.set(u + d, y - 1, INDIGO_1);
        frame.set(u + 3 * d, y, WOOD_8);
        frame.rect(u - 4 * d, y - 1, 1, 3, GOLD_1);
        frame.set(u - 3 * d, y, GOLD_1);
    }
}

pub(super) fn background(frame: &mut Frame, v: &View) {
    water(frame, v);
    plankton(frame, v);
    let bed = v.pearl.y as i32;
    let w = frame.w();
    for x in [w / 5, w * 4 / 5, w - 43] {
        kelp(frame, x, bed - 13, 30, v.t, [BLUE_9, BLUE_13, BLUE_16]);
    }
    wildlife(frame, v);
}

fn exhaust(frame: &mut Frame, v: &View, warm: bool) {
    // Matching bubble size, rise time and light footprint. Five to twelve
    // represents the measured effort ratio, with 100 swimmers on either side.
    let (x, y) = if warm { v.furnace } else { v.pearl }.pixel();
    let (sprite, vents, height, count, strength) = if warm {
        (&FURNACE, 3, 48, 12, 192.0)
    } else {
        (&PEARL, 1, 26, 5, 80.0)
    };
    let span = sprite.w() / 2;
    frame.rect(x - span - 4, y - 2, span * 2 + 8, 3, VIOLET_11);
    frame.rect(x - span, y + 1, span * 2, 1, PINK_9);
    frame.draw(sprite, x, y);
    let glow = 0.92 + 0.08 * wave(v.t, 2.3);
    frame.lamp(x - 4, y - height / 2, 29, (strength * glow) as u8);
    let mut rng = Rng::new(49);
    for i in 0..count {
        let age = (v.t * 0.36 + i as f32 / count as f32).fract();
        let phase = v.t + rng.unit() * 10.0;
        let u = x
            + (i % vents - vents / 2) * 11
            + rng.range(-4, 5)
            + (wave(phase, 2.9) * age * 7.0) as i32;
        let r = if age > 0.87 { 1 } else { rng.range(1, 4) };
        bubble(frame, u, y - height - (age * 50.0) as i32, r, warm);
    }
}

pub(super) fn machines(frame: &mut Frame, v: &View, pulse: f32) {
    if v.compare > 0.0 {
        exhaust(frame, v, true);
    }
    exhaust(frame, v, false);
    let (x, y) = v.pearl.pixel();
    frame.lamp(
        x,
        y - 24,
        20,
        ((1.0 - v.compare) * (105.0 + wave(v.t, 2.2) * 24.0)) as u8,
    );
    if pulse < 0.7 {
        frame.lamp(x, y - 19, 42, (245.0 * (1.0 - pulse / 0.7)) as u8);
    }
}

// The rock stays fixed. Only the free ends of the branches move.
fn sway(frame: &mut Frame, sprite: &Sprite, x: i32, y: i32, tip: i32, t: f32) {
    let left = x - sprite.w() / 2;
    let top = y + 1 - sprite.h();
    let w = sprite.w() as usize;
    for (j, row) in sprite.pixels().chunks_exact(w).enumerate() {
        let f = (1.0 - j as f32 / tip as f32).max(0.0);
        let shift = (wave(t + f * 0.65, 4.7) * f * 2.7).round() as i32;
        for (u, &ink) in row.iter().enumerate() {
            if ink != 0 {
                frame.set(left + u as i32 + shift, top + j as i32, ink);
            }
        }
    }
}

pub(super) fn foreground(frame: &mut Frame, v: &View) {
    let base = (v.pearl.y + 29.0 + v.compare * 17.0).round() as i32;
    let w = frame.w();
    let retreat = if v.tall { 34 } else { 0 };
    let dx = (v.compare * if v.tall { 46.0 } else { 31.0 }) as i32;
    let left = 41 - retreat - dx;
    let right = w - 46 + retreat + dx;
    if !v.tall {
        // Stagger the plate corals. The ledge behind the anchor recedes
        // into ultramarine while the nearest rock keeps its warm highlights.
        let mut cool = [BLUE_9; 256];
        for ink in [INDIGO_3, INDIGO_4, INDIGO_5, INDIGO_6] {
            cool[ink as usize] = BLUE_7;
        }
        for ink in [VIOLET_14, VIOLET_15, VIOLET_17, VIOLET_18, VIOLET_19] {
            cool[ink as usize] = INDIGO_12;
        }
        for ink in [TEAL_1, TEAL_2, SKY_5, SKY_7] {
            cool[ink as usize] = SKY_4;
        }
        for ink in [PINK_6, PINK_7, ORANGE_2, GOLD_2, GOLD_1] {
            cool[ink as usize] = VIOLET_14;
        }
        let how = How {
            swap: Some(&cool),
            ..How::default()
        };
        frame.draw_with(&GARDEN, left + 52, base - 12, &how);
        frame.draw_with(&GARDEN, right - 35, base - 11, &How { flip: true, ..how });
        sway(frame, &GARDEN, left - 5, base - 23, 24, v.t);
        frame.draw_with(
            &GARDEN,
            right + 28,
            base - 65,
            &How {
                flip: true,
                ..How::default()
            },
        );
    }
    kelp(frame, left - 19, base - 22, 63, v.t, [BLUE_8, SKY_3, SKY_5]);
    kelp(
        frame,
        right - 36,
        base - 12,
        44,
        v.t,
        [BLUE_8, SKY_3, SKY_5],
    );
    if v.tall {
        sway(frame, &GARDEN, left + 5, base - 13, 24, v.t);
    }
    sway(frame, &FAN, left + 12, base + 4, 26, v.t + 1.3);
    sway(frame, &ANCHOR, right, base, 19, v.t + 2.7);
    kelp(
        frame,
        left + 41,
        base + 3,
        22,
        v.t,
        [INDIGO_3, SKY_2, TEAL_1],
    );
    kelp(
        frame,
        right + 18,
        base + 5,
        27,
        v.t,
        [INDIGO_3, SKY_2, TEAL_1],
    );
    let mut rng = Rng::new(11);
    for _ in 0..(v.surface * v.w * 0.4) as usize {
        let x = (rng.unit() * v.w + wave(v.t + rng.unit() * 8.0, 3.8) * 5.0) as i32;
        let y = (rng.unit() * v.h - v.t * rng.range(17, 45) as f32 - v.at * 420.0).rem_euclid(v.h);
        bubble(frame, x, y as i32, rng.range(1, 5), false);
    }
}
