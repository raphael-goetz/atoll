//! Planks, pilings and patches of grass frame a channel to the gate.
use super::{
    camera::{Point, View, mix},
    lagoon,
};
use crate::{
    folk::{Act, Person, person_small},
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, ink::*};

pub(super) fn far(f: &mut Frame, v: &View) {
    let (cx, cy) = v.castle;
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    if !v.small || v.w >= 176 {
        crossing(f, (gx, gy), (cx, cy), 4);
    }
    if !v.wide {
        return;
    }
    crossing(f, (cx, cy), (wx, wy), 4);
    // Detached moss steps climb towards the parkour course.
    let look = Look::default();
    for i in 0..4 {
        let x = wx + 48 + i * 12;
        let y = wy - 24 - i * 12;
        if x + 12 > v.w - 4 {
            break;
        }
        blocks::build(f, &["ggg", " m "], x, y, 4, &look);
        if x + 24 > v.w - 4 || i == 3 {
            blocks::build(f, &["x"], x + 4, y - 8, 4, &look);
            f.lamp(x + 6, y - 10, 9, 147);
        }
    }
}

fn crossing(f: &mut Frame, (x, y): Point, (u, v): Point, s: i32) {
    let count = ((u - x) / s).max(1);
    let look = Look::default();
    for i in 0..count {
        let px = x + i * s;
        let py = y + mix(0, (v - y) / s, i as f32 / count as f32) * s;
        let rows: &[&str] = if i % 3 == 0 {
            &["f", "_", "l"]
        } else {
            &["f", "_", " "]
        };
        blocks::build(f, rows, px, py + 2 * s, s, &look);
        if i % 3 == 0 {
            f.rect(px, py + s / 2, s, s / 2, WOOD_2);
            f.rect(px - 1, py + s * 2, s + 2, 1, VIOLET_10);
        }
    }
}

fn patch(f: &mut Frame, v: &View, (x, y): Point, flower: bool) {
    let rows = if flower {
        [" *  ", "gggg", " mc "]
    } else {
        [" LL ", "gggg", " cm "]
    };
    blocks::build(f, &rows, x - 16, y + 16, 8, &Look::default());
    lagoon::mirror(f, v, (x, y + 16), 23, 12);
}

fn walk(f: &mut Frame, v: &View, left: i32, right: i32, y: i32, index: u32) {
    let t = v.t + index as f32 * 6.7;
    let p = (t / 17.4).fract();
    let x = mix(left, right, 1. - (2. * p - 1.).abs());
    person_small(f, &Person::nth(index), Act::Walk, t, x, y, p > 0.5);
}

pub(super) fn front(f: &mut Frame, v: &View) {
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    let (dx, dy) = v.drift;
    if !v.wide {
        if v.small {
            return;
        }
        let y = gy + 8;
        let left = gx - 60;
        crossing(f, (left, y), (gx - 28, y), 8);
        walk(f, v, left + 3, left + 28, y, 1);
        return;
    }
    let left = (gx - 80 + dx / 2).max(6);
    let y = gy + if v.dawn { 24 } else { 32 } + dy / 2;
    let first = (left + 40, y - 8);
    let mid = (left + 120, y);
    let end = (left + 184, y - 8);
    let chain = [
        (left, gy + 8),
        first,
        (left + 72, y),
        mid,
        (left + 160, y),
        end,
        (wx - 44, wy + 8),
    ];
    crossing(f, (left, gy + 8), (gx - 36, gy + 8), 8);
    for pair in chain.windows(2) {
        crossing(f, pair[0], pair[1], 8);
    }
    patch(f, v, first, true);
    patch(f, v, mid, false);
    patch(f, v, end, true);
    walk(f, v, left + 72, left + 104, y, 0);
    if v.dawn {
        walk(f, v, left + 136, left + 160, y, 3);
    }
    let look = Look {
        lit: v.open > 0.72,
        ..Look::default()
    };
    for x in [left + 64, left + 152] {
        let rows = &["pp", "ln"];
        blocks::build(f, rows, x, y, 8, &look);
        blocks::cast_with(f, rows, x, y, 8, &look);
    }
    if wx + 76 < v.w {
        crossing(f, (wx + 36, wy + 8), (wx + 76, wy + 16), 8);
        patch(f, v, (wx + 60, wy + 16), true);
    }
}
