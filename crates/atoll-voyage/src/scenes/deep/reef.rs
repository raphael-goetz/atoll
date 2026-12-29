//! A warm shelf of blocks below the moving surface.

use super::View;
use crate::{
    art::deep::*,
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, GLOW, How, Ink, Rect, Rng, Sprite, ease::wave, ink::*};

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

// The last step of the shelf is seen through several metres of water.
// Keep its contrast low so even a three-pixel swimmer reads in front.
fn shelf(frame: &mut Frame, v: &View) {
    static HAZE: [Ink; 256] = {
        let mut table = [BLUE_9; 256];
        table[0] = 0;
        table[VIOLET_6 as usize] = BLUE_12;
        table[VIOLET_11 as usize] = INDIGO_12;
        table[VIOLET_14 as usize] = BLUE_13;
        table[INDIGO_3 as usize] = BLUE_7;
        table[SKY_5 as usize] = BLUE_13;
        table[PINK_7 as usize] = BLUE_13;
        table
    };
    let (_, y) = v.pearl.pixel();
    let b = if v.w >= 300.0 { 8 } else { 4 };
    let pan = ((v.center.x - v.pearl.x) * 0.18).round() as i32;
    let look = Look {
        swap: Some(&HAZE),
        ..Look::default()
    };
    let lip = (frame.w() / 4).min(b * 9);
    blocks::build(
        frame,
        &["   K", "ss ss  a", "scssssscs   ss", "sssssssssssssscsc"],
        lip - b * 6 - pan,
        y,
        b,
        &look,
    );
    blocks::build(
        frame,
        &[
            "             K",
            "           sss",
            "         Kssssss",
            "      acssssssss",
            "ss  ssssssssssss",
        ],
        frame.w() - lip - b * 10 - pan,
        y,
        b,
        &look,
    );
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

fn coral(frame: &mut Frame, sprite: &Sprite, x: i32, base: i32, t: f32) {
    // The branch above the broad fork leans a single pixel either way.
    // Its lower half remains planted on the stone grid.
    let b = sprite.w();
    let shift = (wave(t + 0.02 * x as f32, 4.7) * 1.1).round() as i32;
    let dx = shift.clamp(-x, (frame.w() - x - b).max(-x));
    let fork = base - b / 2;
    for (row, offset) in [(base - b, dx), (fork, 0)] {
        let how = How {
            clip: Some(Rect::new(0, row, frame.w(), b / 2)),
            ..How::default()
        };
        frame.draw_with(sprite, x + b / 2 + offset, base - 1, &how);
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
        coral(frame, fan, left + b, y - 2 * b, v.t);
        plant(frame, garden, left + 2 * b, y - b);
        kelp(frame, left + 3 * b, y, b, 2, v.t);
        kelp(frame, right - 2 * b, y - 2 * b, b, 2, v.t + 1.4);
        plant(frame, anchor, right - 3 * b, y - b);
        coral(frame, fan, right - 4 * b, y, v.t);
    } else {
        blocks::build(frame, &["ss", "cvv"], left, y + b, b, &look);
        blocks::build(frame, &[" ss", "vsc"], right - 3 * b, y + b, b, &look);
        coral(frame, fan, left + b, y - b, v.t);
        plant(frame, anchor, right - 2 * b, y - b);
    }
}

fn fish(frame: &mut Frame, v: &View) {
    let bed = v.pearl.y as i32;
    let b = v.block;
    for i in 0..3 {
        let phase = v.t + i as f32 * 0.21;
        let swim = wave(phase, 9.3);
        let offset = [9, -4, 17][i as usize];
        let x = b + ((swim + 1.0) * b as f32 * 1.5) as i32 + offset;
        let y = bed - b - i * 6 + (wave(phase, 2.7) * 2.0) as i32;
        let dir = if wave(phase + 2.325, 9.3) > 0.0 {
            1
        } else {
            -1
        };
        frame.rect(x - 3, y - 2, 6, 4, ORANGE_3);
        frame.rect(x - 3, y - 2, 6, 2, GOLD_2);
        let kick = i32::from(wave(phase, 0.44) > 0.0);
        frame.rect(x - 4 * dir - 1, y - 2 + kick, 2, 4 - kick, GOLD_1);
        frame.rect(x - dir, y - 2, 1, 3, GOLD_3);
        frame.rect(x - 2, y + 1, 5, 1, ORANGE_2);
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
    shelf(frame, v);
    sand(frame, v);
    if v.w >= 280.0 {
        fish(frame, v);
    }
    turtle(frame, v);
    corners(frame, v);
}
