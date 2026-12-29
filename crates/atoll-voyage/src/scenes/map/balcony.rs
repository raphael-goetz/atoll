//! A narrow sill and a lapis workbench leave room for the rotating village.

use super::Layout;
use crate::{
    folk::{self, Act, Person},
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, GLOW, ease::wave, ink::*};

const BENCH: &[&str] = &["vuuuuuv", "vbbvbbv"];
const PARAPET: &[&str] = &["vfffvfff", "vvvvvvvv"];
const LANTERN: &[&str] = &["LLll", "bl n", "bV", "vV"];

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
        let edge = start - ((start + 15) / 16) * 16;
        blocks::build(f, LANTERN, edge, 64, 16, &look);
        blocks::cast(f, LANTERN, edge, 64, 16);
        blocks::build(f, BENCH, start, h, 16, &look);
    } else {
        blocks::build(f, &["vuuuv"], x - 40, h, 16, &look);
    }
    let width = if l.wide { 40 } else { 24 };
    let y = l.table;
    f.rect(x - width, y - 2, 2 * width, 4, SKY_4);
    f.rect(x - width + 1, y - 2, 2 * width - 2, 1, SKY_10 | GLOW);
    for i in -width + 1..width {
        let light = (i.abs() - (l.time * 16.) as i32).rem_euclid(16);
        let ink = if light < 4 { SKY_10 } else { SKY_9 };
        f.rect(x + i, y - 1, 1, 2, ink | GLOW);
    }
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
    let red = if l.time.rem_euclid(6.7) < 1.6 {
        Act::Paint
    } else {
        Act::Look
    };
    let blue = if (l.time + 1.6).rem_euclid(5.3) < 1.2 {
        Act::Talk
    } else {
        Act::Point
    };
    folk::person_big(f, &Person::nth(0), red, l.time, left, floor, false);
    folk::person_big(f, &Person::nth(1), blue, l.time, right, floor, true);
    let intensity = (105. + 95. * l.colour + 18. * wave(l.time, 3.8)) as u8;
    for x in [left + 10, right - 10] {
        f.lamp(x, floor - 25, 25, intensity);
    }
}
