//! A narrow sill and a lapis workbench leave room for the rotating village.

use super::Layout;
use crate::{
    folk::{self, Act, Person},
    world::blocks::{self, Look},
};
use atoll_tide::{
    Frame, GLOW,
    ease::{span, wave},
    ink::*,
};

const BENCH: &[&str] = &["vuuuuuv", "vbbvbbv"];
const PARAPET: &[&str] = &["vfffvfff", "vvvvvvvv"];
const LANTERN: &[&str] = &["LLpp", "lV n", "LV", "V"];

pub(super) fn stage(f: &mut Frame, l: &Layout) {
    if l.compact {
        return;
    }
    let look = Look {
        time: l.time,
        ..Look::default()
    };
    let (x, h) = (l.x, f.h());
    if l.wide {
        let start = x - 56;
        for i in -3..=3 {
            blocks::build(f, PARAPET, start + i * 128, h, 16, &look);
        }
        blocks::build(f, LANTERN, 0, 64, 16, &look);
        blocks::cast(f, LANTERN, 0, 64, 16);
        blocks::build(f, BENCH, start, h, 16, &look);
    } else {
        blocks::build(f, &["vuuuv"], x - 40, h, 16, &look);
    }
    let width = if l.wide { 40 } else { 24 };
    let y = l.table;
    f.rect(x - width, y + 2, width * 2, 2, BLUE_1);
    f.rect(x - width, y - 2, 2 * width, 4, SKY_4);
    f.rect(x - width + 1, y - 2, 2 * width - 2, 1, SKY_10 | GLOW);
    for i in -width + 1..width {
        let light = (i.abs() - (l.time * 16.) as i32).rem_euclid(16);
        let ink = if light < 4 { SKY_10 } else { SKY_9 };
        f.rect(x + i, y - 1, 1, 2, ink | GLOW);
    }
    // Brass clasps and an inset compass rose on the central block.
    for dx in [-width, width - 3] {
        f.rect(x + dx, y - 3, 3, 8, ORANGE_1);
        f.rect(x + dx, y - 3, 3, 3, GOLD_2);
        f.rect(x + dx, y, 2, 3, ORANGE_3);
    }
    let mid = y + if l.wide { 10 } else { 9 };
    f.rect(x - 7, mid - 6, 14, 12, BLUE_1);
    f.rect(x - 6, mid - 5, 12, 10, BLUE_5);
    for i in -5_i32..=5 {
        let length = match i.abs() {
            0 => 5,
            1 => 3,
            2 => 2,
            _ => 1,
        };
        let ink = if i < 0 { SKY_9 } else { SKY_4 };
        f.rect(x + i, mid - length, 1, length * 2, ink | GLOW);
    }
    f.rect(x - 1, mid - 2, 3, 3, GOLD_2 | GLOW);
    f.set(x, mid - 1, WHITE_2 | GLOW);
    f.lamp(x, y, 48, 180);
}

pub(super) fn builders(f: &mut Frame, l: &Layout) {
    if !l.wide {
        return;
    }
    let floor = f.h() - 16;
    let offset = (f.w() / 4).min(128);
    let left = l.x - offset;
    let right = l.x + offset;
    let red = if (l.time + 3.5).rem_euclid(6.7) < 2.4 {
        Act::Paint
    } else {
        Act::Stand
    };
    let blue = if (l.time + 0.6).rem_euclid(5.3) < 1.2 {
        Act::Talk
    } else {
        Act::Point
    };
    folk::person_big(f, &Person::nth(0), red, l.time, left, floor, false);
    folk::person_big(f, &Person::nth(1), blue, l.time, right, floor, true);
    let intensity = (62. + 125. * l.colour + 18. * wave(l.time, 3.8)) as u8;
    for (x, facing) in [(left, 1), (right, -1)] {
        f.lamp(x + facing * 10, floor - 25, 25, intensity);
        rim_light(f, l, floor, x, facing);
    }
}

// Pick up the model's light only on the edge of each square portrait.
// Find that edge anew for every row so it follows the pose and the blink.
fn rim_light(f: &mut Frame, l: &Layout, floor: i32, x: i32, facing: i32) {
    let lit = (span(l.at, 0.07, 0.23) * 25.) as i32;
    for i in 0..lit {
        let y = floor - 20 - i;
        let warm = i as f32 <= l.colour * 26. - 1.;
        let shine = if warm { GOLD_3 } else { SKY_10 };
        let edge = if warm { ORANGE_3 } else { SKY_9 };
        for dx in (8..=17).rev() {
            let px = x + facing * dx;
            let ink = f.get(px, y) & !GLOW;
            let cheek = matches!(ink, WOOD_5 | WOOD_6 | WOOD_8 | GOLD_3 | WOOD_3 | RED_6);
            if cheek
                || matches!(
                    ink,
                    RED_1 | RED_2 | RED_4 | ORANGE_1 | ORANGE_2 | ORANGE_3 | GOLD_2
                )
            {
                f.set(px, y, (if cheek { shine } else { edge }) | GLOW);
                break;
            }
        }
    }
}
