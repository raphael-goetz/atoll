//! A mason's crane at sunset, a pennant above the finished tower at sunrise.
mod crane;

use super::camera::View;
use crate::world::blocks::{self, Look};
use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{span, wave},
    ink::*,
    ramp_swap,
};
use std::sync::LazyLock;

const SHORE: &[&str] = &["ggggggggggggggg", " mcscbcmmsccsm "];
// Separate crowns overlap in steps, with golden leaves on the sunward edge.
const SHADE: &[&str] = &["   LL", "  LLLL", " LLLLLL", " LLlL", "  Vl"];
const CROWN: &[&str] = &["  LL", " LLLL", "LLLL L", "VL"];
const SUNLIT: &[&str] = &["  L", " LL", "L"];
const FOLIAGE: &[Ink] = &[SKY_1, LEAF_1, LEAF_3, LEAF_4, LEAF_7];
static COOL: LazyLock<[Ink; 256]> =
    LazyLock::new(|| ramp_swap(FOLIAGE, &[INDIGO_2, SKY_1, STONE_3, LEAF_1, LEAF_3]));
static SUN: LazyLock<[Ink; 256]> =
    LazyLock::new(|| ramp_swap(FOLIAGE, &[LEAF_1, LEAF_3, LEAF_6, LEAF_7, LEAF_8]));
const COTTAGE: &[&str] = &["     b", "  rrrb", "rrorrrr", "owEpoo", "wwDppp"];
const TOWER: &[&str] = &[
    "w ww b", "wwwwbb", " wowb", " wwwb", " wowb", " wEwb", " bDbb",
];
const S: i32 = 8;

/// The centre of the lawn is (x,y). Leave two courses down to the sea.
pub(super) fn draw(f: &mut Frame, v: &View, evening: f32) {
    let (x, y) = v.yard;
    let (t, dawn) = (v.t, v.dawn);
    if x < -60 || x >= f.w() + 60 {
        return;
    }
    let look = Look {
        time: t,
        ..Look::default()
    };
    blocks::build(f, SHORE, x - 60, y + 16, S, &look);
    let crown = if v.low_roof() { v.mast_height() } else { 72 };
    orchard(f, t, x + 4, y - crown, &look);
    blocks::build(
        f,
        COTTAGE,
        x + 4,
        y,
        S,
        &Look {
            lit: false,
            ..Look::default()
        },
    );
    blocks::build(f, &["*"], x + 52, y, S, &look);
    windows(f, t, x, y, evening);
    if dawn {
        blocks::build(f, TOWER, x - 52, y, S, &look);
        blocks::cast(f, TOWER, x - 52, y, S);
        f.rect(x - 52, y - 41, 48, 2, VIOLET_6);
        f.rect(x - 52, y - 42, 34, 1, WOOD_7);
        banner(f, t, x - 28, y - 70);
        stall(f, x - 60, y, false, &look);
        stall(f, x - 20, y, true, &look);
        stall(f, x + 36, y, false, &look);
    } else {
        crane::draw(f, t, x, y, v.mast_height(), &look);
        blocks::build(f, &["C"], x - 4, y, S, &look);
    }
    chimney(f, t, x + 48, y - 40, dawn);
}

fn orchard(f: &mut Frame, t: f32, x: i32, y: i32, look: &Look) {
    blocks::build(
        f,
        SHADE,
        x,
        y + 40,
        S,
        &Look {
            swap: Some(&COOL),
            ..*look
        },
    );
    blocks::build(f, CROWN, x, y + 32, S, look);
    blocks::build(
        f,
        SUNLIT,
        x,
        y + 24,
        S,
        &Look {
            swap: Some(&SUN),
            ..*look
        },
    );
    // A breeze runs along the crown. Each fruit catches the sun in turn.
    for (dx, dy) in [(6, 21), (13, 16), (20, 12), (31, 20), (41, 22)] {
        let wind = wave(t - dx as f32 * 0.06, 3.9);
        let u = x + dx + i32::from(wind > 0.55);
        let v = y + dy;
        f.rect(u, v - 1, 1, 2, LEAF_1);
        f.rect(u - 1, v, 3, 3, RED_2);
        f.rect(u - 1, v, 2, 2, if wind > 0.3 { ORANGE_3 } else { RED_6 });
        f.set(u - 1, v, GOLD_3);
    }
    f.lamp(x + 16, y + 9, 18, 87);
}

fn windows(f: &mut Frame, t: f32, x: i32, y: i32, evening: f32) {
    for (dx, dy, start) in [
        (8, -12, 0.05),
        (24, -20, 0.3),
        (40, -12, 0.55),
        (48, -12, 0.8),
    ] {
        let light = span(evening, start, start + 0.15);
        if light > 0.0 {
            let (left, base) = (x + dx - 4, y + dy + 4);
            let pulse = wave(t + dx as f32, 2.7) + 0.32 * wave(t, 0.57);
            blocks::build(
                f,
                &["o"],
                left,
                base,
                S,
                &Look {
                    time: t,
                    ..Look::default()
                },
            );
            f.lamp(x + dx, y + dy, 12, ((185. + pulse * 22.) * light) as u8);
        }
    }
}

fn chimney(f: &mut Frame, t: f32, x: i32, y: i32, dawn: bool) {
    let (shade, rim) = if dawn {
        (VIOLET_17, PINK_11)
    } else {
        (VIOLET_11, PINK_9)
    };
    f.rect(x - 5, y - 2, 10, 2, VIOLET_2);
    f.rect(x - 5, y - 2, 8, 1, PINK_9);
    for i in 0..4 {
        let age = (t / 4.7 + i as f32 * 0.25).fract();
        let dx = 11. * age * age + 1.6 * wave(t - age, 2.8);
        let cx = x + dx.round() as i32;
        let cy = y - 3 - (age * 22.).round() as i32;
        let size = if age > 0.16 && age < 0.73 { 4 } else { 2 };
        f.rect(cx - size / 2, cy - size, size, size, shade);
        f.rect(cx - size / 2, cy - size, size - 1, 1, rim);
    }
}

fn stall(f: &mut Frame, left: i32, y: i32, blue: bool, look: &Look) {
    let awning = if blue { "UUU" } else { "RRR" };
    blocks::build(f, &[awning, " n "], left, y, S, look);
    let (fruit, glint) = if blue {
        (LEAF_4, LEAF_8)
    } else {
        (RED_3, ORANGE_3)
    };
    for dx in [0, 16] {
        let u = left + dx;
        f.rect(u + if dx == 0 { 1 } else { 5 }, y - 9, 2, 8, RED_1);
        // Orchard crates, stacked just below the scalloped valance.
        f.rect(u, y - 3, 8, 3, WOOD_1);
        f.rect(u, y - 3, 7, 1, WOOD_5);
        for (i, h) in [(1, 5), (3, 7), (5, 5)] {
            f.rect(u + i, y - h, 2, 2, fruit);
            f.set(u + i, y - h, glint);
        }
    }
    for dx in [4, 12, 20] {
        f.rect(left + dx, y - 16, 4, 6, WHITE_2);
        f.rect(left + dx, y - 10, 4, 2, WOOD_7);
        f.rect(
            left + dx - 4,
            y - 10,
            4,
            3,
            if blue { BLUE_11 } else { RED_3 },
        );
    }
    f.lamp(left + 12, y - 4, 9, 142);
}

fn banner(f: &mut Frame, t: f32, x: i32, y: i32) {
    f.rect(x - 1, y, 2, 23, RED_1);
    f.rect(x - 1, y, 1, 23, WOOD_3);
    f.rect(x - 2, y - 2, 4, 4, GOLD_2 | GLOW);
    for i in 0..11 {
        let phase = t - i as f32 * 0.17;
        let fold = wave(phase, 2.55);
        let dy = (fold * i as f32 * 0.24).round() as i32;
        let top = y + 2 + dy;
        let u = x + 1 + i * 4;
        let cloth = if fold > 0.4 { RED_4 } else { RED_6 };
        if i < 8 {
            f.rect(u, top, 4, 8, cloth);
            f.rect(u, top, 4, 1, RED_8);
            f.rect(u, top + 7, 4, 1, RED_3);
            if i == 1 {
                f.rect(u, top + 2, 4, 4, GOLD_3);
                f.rect(u + 1, top + 3, 2, 2, cloth);
            }
        } else {
            f.rect(u, top, 4, 3, cloth);
            if i < 10 {
                f.rect(u, top + 5, 4, 2, RED_4);
            }
        }
    }
}
