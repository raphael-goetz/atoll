//! A warm shelf of blocks below the moving surface.

use super::View;
use crate::{
    art::deep::*,
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, GLOW, Ink, Rng, Sprite, ease::wave, ink::*};

// Copy uninterrupted rows. Mirror only the ends that show on a wide canvas.
fn band(dst: &mut [Ink], sprite: &Sprite, center: i32, y: i32) {
    let w = sprite.w() as usize;
    let src = &sprite.pixels()[y as usize * w..][..w];
    let left = center - w as i32 / 2;
    let a = left.clamp(0, dst.len() as i32) as usize;
    let b = (left + w as i32).clamp(0, dst.len() as i32) as usize;
    if b > a {
        let start = (a as i32 - left) as usize;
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
    // Keep the broken surface reflections. The shafts move on larger
    // horizontal steps, becoming more widely spaced deeper down.
    let top = (v.h * 0.095).clamp(7.0, 23.0) as i32;
    let stride = if v.block == 8 { 3 } else { 5 };
    let sun = (v.w * 0.51) as i32;
    for y in 0..frame.h() {
        let (source, drift) = if y < top {
            let f = y as f32;
            (
                37 - top + y,
                3.0 * wave(v.t + f * 0.17, 3.8) + 2.0 * wave(v.t + f * 0.35, 2.1),
            )
        } else {
            let level = (y - top) / stride;
            let source = 37 + level * 8;
            let sway = wave(v.t + level as f32 * 0.12, 8.5);
            (source, sway * (4.0 + level as f32 * 0.4))
        };
        if source >= LAYER_SUN.h() {
            break;
        }
        let row = frame.row(y);
        band(row, &LAYER_SUN, sun + drift.round() as i32, source);
        // Keep the sunlit ceiling bright and grade the broad lower steps
        // down toward marine blue behind the top stroke of the figures.
        if source >= 52 {
            for ink in row {
                *ink = match *ink {
                    SKY_9 | SKY_7 | TEAL_3 => SKY_4,
                    SKY_6 | SKY_4 if source >= 60 => BLUE_16,
                    BLUE_16 if source >= 76 => BLUE_14,
                    other => other,
                };
            }
        }
    }
    let mut rng = Rng::new(6751);
    for i in 0..(v.w * v.h / 1550.0) as usize {
        let phase = rng.unit() * 22.0;
        let x = (rng.unit() * v.w + 4.0 * wave(v.t + phase, 7.1)) as i32;
        let y = (rng.unit() * v.h - v.t * rng.range(1, 5) as f32).rem_euclid(v.h) as i32;
        let light = wave(v.t + phase, 3.5);
        if light > 0.89 && i % 4 == 1 {
            frame.rect(x - 1, y, 3, 1, SKY_8);
            frame.rect(x, y - 1, 1, 3, SKY_8);
            frame.set(x, y, SKY_10 | GLOW);
        } else if light > 0.14 {
            frame.set(x, y, if i % 3 == 0 { SKY_8 } else { BLUE_15 });
        }
    }
}

fn sand(frame: &mut Frame, v: &View) {
    let b = v.block;
    let (cx, y) = v.pearl.pixel();
    let left = (cx - b / 2).rem_euclid(b) - b;
    let look = Look::default();
    let phase = (wave(v.t, 5.1) * 5.0) as i32;
    for x in (left..frame.w()).step_by(b as usize) {
        blocks::build(frame, &["S"], x, y + b, b, &look);
        // Shallow steps of sand and moving caustics across their edges.
        let top = y - i32::from((x / b).rem_euclid(5) == 2);
        frame.rect(x, top, b, 1, GOLD_3);
        frame.rect(x + b - 1, y, 1, b, RED_9);
        frame.rect(x, y + b - 3, b, 3, PINK_9);
        frame.rect(x, y + b - 4, b - 1, 1, WOOD_5);
        for j in 1..b / 2 {
            for i in 0..b - 1 {
                let u = (x + i + phase + j / 2).rem_euclid(LAYER_SAND.w());
                let ink = LAYER_SAND.get(u, j);
                if matches!(ink, GOLD_3 | WOOD_5 | RED_9) {
                    frame.set(x + i, y + j, ink);
                }
            }
        }
    }
}

fn kelp(frame: &mut Frame, x: i32, y: i32, b: i32, tiles: i32, t: f32) {
    // The stems keep a square joint as successive leaves catch the current.
    for i in 0..tiles {
        let phase = t + 0.07 * x as f32 + i as f32 * 0.34;
        let dx = (wave(phase, 4.7) * i as f32 * 1.6).round() as i32;
        let u = x + b / 2 + dx;
        let v = y - (i + 1) * b;
        let r = b / 4;
        frame.rect(u - r / 2, v, r, b + 1, SKY_3);
        frame.rect(u - r / 2, v, r / 2, b, SKY_5);
        for j in 0..2 {
            let side = if j == 0 { 1 } else { -1 };
            let px = u - r / 2 + side * r;
            let py = v + j * 2 * r;
            frame.rect(px, py, r, r + 1, SKY_5);
            frame.rect(px, py, r, 1, TEAL_2);
            frame.rect(px, py + 1, r / 2, r, TEAL_1);
            frame.rect(px.min(u - r / 2), py + r, r * 2, r / 2, SKY_5);
        }
        frame.rect(u - r / 2, v, 1, r, TEAL_2);
    }
}

fn corners(frame: &mut Frame, v: &View) {
    let b = v.block;
    let (_, y) = v.pearl.pixel();
    let left = (frame.w() / 2 - b / 2).rem_euclid(b) - b;
    let right = frame.w() - left;
    let wide = frame.w() >= b * 18;
    let (fan, garden, anchor) = if b == 16 {
        (&FAN, &GARDEN, &ANCHOR)
    } else {
        (&FAN_SMALL, &GARDEN_SMALL, &ANCHOR_SMALL)
    };
    let look = Look::default();
    let plant = |f: &mut Frame, s: &Sprite, x: i32, base: i32| f.draw(s, x + b / 2, base - 1);
    if wide {
        blocks::build(frame, &["ss", "ccs", "vsvc"], left, y + b, b, &look);
        blocks::build(
            frame,
            &["    c", "   ss", "  csv", " svcc"],
            right - 5 * b,
            y + b,
            b,
            &look,
        );
        plant(frame, fan, left + b, y - 2 * b);
        plant(frame, garden, left + 2 * b, y - b);
        kelp(frame, left + 3 * b, y, b, 2, v.t);
        kelp(frame, right - 2 * b, y - 2 * b, b, 2, v.t + 1.4);
        plant(frame, anchor, right - 3 * b, y - b);
        plant(frame, fan, right - 4 * b, y);
    } else {
        blocks::build(frame, &["ss", "cvv"], left, y + b, b, &look);
        blocks::build(frame, &[" ss", "vsc"], right - 3 * b, y + b, b, &look);
        plant(frame, fan, left + b, y - b);
        plant(frame, anchor, right - 2 * b, y - b);
    }
}

fn bubble(frame: &mut Frame, x: i32, y: i32, r: i32, warm: bool) {
    let (dark, rim, glint) = if warm {
        (PINK_5, RED_8, WOOD_8)
    } else {
        (BLUE_15, SKY_8, SKY_10)
    };
    if r == 0 {
        frame.set(x, y, glint);
        return;
    }
    frame.rect(x - r, y - r, 2 * r + 1, 1, rim);
    frame.rect(x - r, y - r, 1, 2 * r, rim);
    frame.rect(x - r, y + r, 2 * r + 1, 1, dark);
    frame.rect(x + r, y - r, 1, 2 * r, dark);
    frame.rect(x - r, y - r, r, 1, glint | GLOW);
}

fn fish(frame: &mut Frame, v: &View) {
    let bed = v.pearl.y as i32;
    let b = v.block;
    for i in 0..3 {
        let phase = v.t + i as f32 * 0.44;
        let swim = wave(phase, 9.3);
        let x = b + ((swim + 1.0) * b as f32 * 1.5) as i32 + i * 7;
        let y = bed - b - i * 6 + (wave(phase, 2.7) * 2.0) as i32;
        let dir = if wave(phase + 2.325, 9.3) > 0.0 {
            1
        } else {
            -1
        };
        frame.rect(x - 3, y - 2, 6, 4, ORANGE_3);
        frame.rect(x - 3, y - 2, 6, 2, GOLD_2);
        frame.rect(x - 4 * dir - 1, y - 2, 2, 4, GOLD_1);
        frame.set(x + dir, y - 1, INDIGO_1);
    }
}

fn turtle(frame: &mut Frame, v: &View) {
    if v.w < 240.0 || v.compare > 0.0 {
        return;
    }
    let x = (v.w + 24.0 - (v.w + 48.0) * ((v.at - 0.09) / 0.55).clamp(0.0, 1.0)) as i32;
    let y = v.pearl.y as i32 - v.block - 1 + (wave(v.t, 5.7) * 2.0) as i32;
    let fin = [0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 4, 3, 2, 1];
    frame.draw(TURTLE.at(fin[(v.t * 7.0) as usize % fin.len()]), x, y);
}

pub(super) fn background(frame: &mut Frame, v: &View) {
    water(frame, v);
    sand(frame, v);
    if v.w >= 280.0 {
        fish(frame, v);
    }
    turtle(frame, v);
    corners(frame, v);
}

fn exhaust(frame: &mut Frame, v: &View, warm: bool) {
    // The effort comparison is 5:12, with 100 swimmers on either side.
    // Keep bubble sizes, lifetimes and lamp falloff identical.
    let b = v.block;
    let (x, y) = if warm { v.furnace } else { v.pearl }.pixel();
    let (sprite, height, count, strength) = if warm {
        (
            if b == 16 { &FURNACE } else { &FURNACE_SMALL },
            2 * b,
            12,
            192.0,
        )
    } else {
        (if b == 16 { &PEARL } else { &PEARL_SMALL }, b, 5, 80.0)
    };
    frame.rect(x - sprite.w() / 2, y, sprite.w() + 2, 2, PINK_9);
    frame.draw(sprite, x, y - 1);
    let glow = 0.92 + 0.08 * wave(v.t, 2.3);
    frame.lamp(x, y - height / 2, b + 6, (strength * glow) as u8);
    let mut rng = Rng::new(49);
    for i in 0..count {
        let age = (v.t * 0.36 + i as f32 / count as f32).fract();
        let phase = v.t + rng.unit() * 10.0;
        let vent = if warm {
            if i % 2 == 0 { -b / 2 } else { b / 2 }
        } else {
            0
        };
        let u = x + vent + rng.range(-3, 4) + (wave(phase, 2.9) * age * 5.0) as i32;
        let r = if age > 0.87 {
            0
        } else {
            rng.range(0, b / 8 + 1)
        };
        bubble(
            frame,
            u,
            y - height - (age * b as f32 * 2.1) as i32,
            r,
            warm,
        );
    }
}

pub(super) fn machines(frame: &mut Frame, v: &View, pulse: f32) {
    if v.compare > 0.0 {
        exhaust(frame, v, true);
    }
    exhaust(frame, v, false);
    let (x, y) = v.pearl.pixel();
    if pulse < 0.7 {
        frame.lamp(x, y - v.block, 32, (245.0 * (1.0 - pulse / 0.7)) as u8);
    }
}
