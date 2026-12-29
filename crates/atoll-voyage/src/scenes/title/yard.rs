//! A mason's crane at sunset, a pennant above the finished tower at sunrise.
use crate::world::blocks::{self, Look};
use atoll_tide::{
    Frame, GLOW, How, Ink, Rect,
    ease::{lerp, smooth, span, wave},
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
static TIMBER: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        &[PINK_1, WOOD_1, WOOD_2, WOOD_3, WOOD_5],
        &[VIOLET_1, PINK_1, RED_1, ORANGE_1, WOOD_5],
    )
});
const COTTAGE: &[&str] = &["     b", "  rrrb", "rrorrrr", "owEpoo", "wwDppp"];
const CRANE: &[&str] = &[
    "ppppppp", "     _l", "      l", "      l", "      l", "      l", "      l", "p     l",
];
const STONE: &[&str] = &["wwwb", "wwwb"];
const COURSE: &[&str] = &["wwwb"];
const TOWER: &[&str] = &["w wb", "wwwb", "wowb", "wwwb", "wowb", "wEwb", "bDbb"];
const S: i32 = 8;

/// The centre of the lawn is (x,y). Leave two courses down to the sea.
pub(crate) fn draw(f: &mut Frame, t: f32, x: i32, y: i32, dawn: bool, evening: f32) {
    if x < -60 || x >= f.w() + 60 {
        return;
    }
    let look = Look {
        time: t,
        ..Look::default()
    };
    blocks::build(f, SHORE, x - 60, y + 16, S, &look);
    orchard(f, t, x + 4, y - 72, &look);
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
        blocks::build(f, TOWER, x - 44, y, S, &look);
        blocks::cast(f, TOWER, x - 44, y, S);
        banner(f, t, x - 28, y - 70);
        stall(f, x - 60, y, false, &look);
        stall(f, x - 20, y, true, &look);
        stall(f, x + 36, y, false, &look);
    } else {
        crane(f, t, x, y, &look);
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

fn crane(f: &mut Frame, t: f32, x: i32, y: i32, look: &Look) {
    blocks::build(
        f,
        CRANE,
        x - 60,
        y,
        S,
        &Look {
            swap: Some(&TIMBER),
            ..*look
        },
    );
    // The hoist runs on a brass rail. Metal straps bind the mast to the boom.
    f.rect(x - 60, y - 64, 54, 1, WOOD_5);
    f.rect(x - 60, y - 57, 48, 1, RED_1);
    f.rect(x - 60, y - 58, 48, 1, ORANGE_3);
    for dx in [-60, -14] {
        f.rect(x + dx, y - 65, 3, 10, VIOLET_2);
        f.rect(x + dx, y - 65, 2, 8, RED_3);
        f.rect(x + dx, y - 65, 2, 2, GOLD_2);
    }
    for dy in [-55, -34, -9] {
        f.rect(x - 13, y + dy, 10, 4, VIOLET_1);
        f.rect(x - 13, y + dy, 8, 2, RED_3);
        f.rect(x - 12, y + dy, 2, 2, WOOD_5);
    }
    blocks::build(f, STONE, x - 44, y, S, look);
    blocks::build(f, &["h", "h", "h"], x - 12, y, S, look);
    blocks::build(f, &["fffff", "l   l"], x - 52, y, S, look);
    // The hoist shuttles between the supply lift and the next open cell.
    // After four placements the whole course beds into the scaffold together.
    let course = (t / 11.6 + 2.2).rem_euclid(4.0);
    let p = course.fract();
    let index = course as usize;
    let shown = index + usize::from(p >= 0.68);
    let seat = if shown == 4 {
        (8.0 * smooth(span(p, 0.87, 1.0))).round() as i32
    } else {
        0
    };
    blocks::build(
        f,
        COURSE,
        x - 44,
        y - 16 + seat,
        S,
        &Look {
            shown,
            ..Look::default()
        },
    );
    let target = x - 40 + index as i32 * S;
    let pallet = x - 56;
    let slide = smooth(span(p, 0.19, 0.54)) - smooth(span(p, 0.77, 0.95));
    let pulley = lerp(pallet as f32, target as f32, slide).round() as i32;
    let sway = wave(span(p, 0.19, 0.6), 1.0) - wave(span(p, 0.77, 0.98), 1.0);
    let load = pulley - (1.6 * sway).round() as i32;
    let lift = smooth(span(p, 0.02, 0.19)) - smooth(span(p, 0.88, 1.0));
    let drop = smooth(span(p, 0.55, 0.68)) - smooth(span(p, 0.71, 0.8));
    let high = lerp(-8.0, -40.0, lift);
    let bottom = y + lerp(high, -16.0, drop).round() as i32;

    f.line(pulley, y - 56, load, bottom - 10, PINK_1);
    f.rect(pulley - 4, y - 61, 8, 7, VIOLET_1);
    f.rect(pulley - 3, y - 60, 6, 5, RED_3);
    f.rect(pulley - 2, y - 60, 4, 4, ORANGE_3);
    let tooth = ((pulley + bottom) / 3).rem_euclid(2);
    f.rect(pulley - 2 + tooth, y - 60, 2, 2, GOLD_3);
    f.rect(load - 1, bottom - 12, 2, 4, WOOD_1);
    f.rect(load - 4, bottom - 10, S, 2, RED_2);
    f.rect(load - 3, bottom - 10, 5, 1, ORANGE_3);
    if p < 0.68 {
        let kind = if index == 3 { 'b' } else { 'w' };
        if let Some(tile) = blocks::tile(kind, S) {
            f.draw(tile, load, bottom - 1);
            for dx in [-4, 2] {
                f.rect(load + dx, bottom - 8, 2, 4, RED_1);
                f.set(load + dx, bottom - 8, ORANGE_3);
            }
        }
    } else {
        let age = span(p, 0.68, 0.75);
        if age < 1.0 {
            let rise = (wave(age, 2.0) * 4.).round() as i32;
            for side in [-1, 1] {
                let px = target + side * (4 + (4. * age) as i32);
                f.rect(px, y - 17 - rise, 2, 2, WOOD_7);
                f.set(px + side, y - 19 - rise, PINK_9);
            }
        }
        let next = if index == 2 { 'b' } else { 'w' };
        if let Some(tile) = blocks::tile(next, S) {
            let height = (8. * smooth(span(p, 0.72, 0.89))).round() as i32;
            let clip = Rect::new(pallet - 4, y - 16, S, S);
            f.draw_with(
                tile,
                pallet,
                y - 1 - height,
                &How {
                    clip: Some(clip),
                    ..How::default()
                },
            );
        }
    }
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
    blocks::build(f, &[awning, "pnp"], left, y, S, look);
    for dx in [4, 12, 20] {
        f.rect(left + dx, y - 16, 4, 6, WHITE_2);
        f.rect(left + dx, y - 10, 4, 2, WOOD_7);
    }
    f.lamp(left + 12, y - 4, 9, 142);
}

fn banner(f: &mut Frame, t: f32, x: i32, y: i32) {
    f.rect(x - 1, y, 2, 23, RED_1);
    f.rect(x - 1, y, 1, 23, WOOD_3);
    f.rect(x - 2, y - 2, 4, 4, GOLD_2 | GLOW);
    for i in 0..12 {
        let phase = t - i as f32 * 0.17;
        let fold = wave(phase, 2.55);
        let dy = (fold * i as f32 * 0.24).round() as i32;
        let top = y + 2 + dy;
        let u = x + 1 + i * 4;
        let cloth = if fold > 0.4 { RED_4 } else { RED_6 };
        if i < 9 {
            f.rect(u, top, 4, 8, cloth);
            f.rect(u, top, 4, 1, RED_8);
            f.rect(u, top + 7, 4, 1, RED_3);
        } else {
            f.rect(u, top, 4, 3, cloth);
            if i < 11 {
                f.rect(u, top + 5, 4, 2, RED_4);
            }
        }
    }
}
