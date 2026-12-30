//! Planks, pilings and patches of grass frame a channel to the gate.
use super::{
    camera::{Point, View, mix},
    lagoon,
};
use crate::{
    folk::{Act, Person, person, person_small},
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, Ink, ease::span, ink::*, ramp_swap};
use std::sync::LazyLock;

// The undersides reflect violet water. Only the handrail catches direct sun.
static OAK: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        &[PINK_1, WOOD_1, WOOD_2, WOOD_3, WOOD_5],
        &[INDIGO_1, PINK_1, RED_2, WOOD_3, WOOD_5],
    )
});
static SHADE: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        &[PINK_1, WOOD_1, WOOD_2, WOOD_3, WOOD_5],
        &[INDIGO_1, VIOLET_1, PINK_1, PINK_3, RED_3],
    )
});

pub(super) fn far(f: &mut Frame, v: &View) {
    let (cx, cy) = v.castle;
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    if v.channel() {
        crossing(f, (gx, gy - 8), (wx, wy - 8), 4);
        return;
    }
    if v.arena() {
        crossing(f, (gx, gy), (cx, cy), 4);
    }
    if !v.wide() {
        return;
    }
    crossing(f, (cx, cy), (wx, wy), 4);
    // Detached moss steps climb towards the parkour course.
    let look = Look::default();
    let limit = if v.panorama() {
        v.boat().0 - 20
    } else {
        v.w - 4
    };
    for i in 0..4 {
        let x = wx + 48 + i * 12;
        let y = wy - 24 - i * 12;
        if x + 12 > limit || (v.panorama() && y - 12 < v.h / 5) {
            break;
        }
        blocks::build(f, &["ggg", " m "], x, y, 4, &look);
        if x + 24 > limit || i == 3 {
            blocks::build(f, &["x"], x + 4, y - 8, 4, &look);
            f.lamp(x + 6, y - 10, 9, 147);
        }
    }
}

fn crossing(f: &mut Frame, (x, y): Point, (u, v): Point, s: i32) {
    let count = ((u - x + s - 1) / s).max(1);
    let look = Look {
        swap: Some(&OAK),
        ..Look::default()
    };
    let shade = Look {
        swap: Some(&SHADE),
        ..Look::default()
    };
    for i in 0..count {
        let px = x + i * s;
        let py = y + mix(0, (v - y) / s, i as f32 / count as f32) * s;
        // Fill the vertical riser on the high side of each change in level.
        // Overlap the last step with the next landing even on a short span.
        let next = y + mix(0, (v - y) / s, (i + 1) as f32 / count as f32) * s;
        if next != py {
            let riser = if next > py { px } else { px + s };
            blocks::build(f, &["p"], riser, py.max(next) + s / 2, s, &look);
        }
        // A short rail at each end frames the open gangway.
        if i < 2 || i >= count - 2 {
            blocks::build(f, &["f"], px, py, s, &look);
        }
        if i % 4 == 0 {
            blocks::build(f, &["l"], px, py + s + s / 2, s, &shade);
            f.rect(px - 1, py + s + s / 2, s + 2, 1, VIOLET_10);
            f.rect(px + 1, py + s + s / 2 + 2, s - 1, 1, INDIGO_7);
        }
        blocks::build(f, &["_"], px, py + s, s, &look);
        f.rect(px, py, s - 1, 1, WOOD_5);
    }
}

fn patch(f: &mut Frame, v: &View, (x, y): Point, flower: bool) {
    let rows = if flower {
        [" * ", "ggg", " m "]
    } else {
        [" LL ", "gggg", " cm "]
    };
    let width = rows[1].len() as i32 * 8;
    blocks::build(f, &rows, x - width / 2, y + 16, 8, &Look::default());
    lagoon::mirror(f, v, (x, y + 16), width / 2, 11);
}

fn walk(f: &mut Frame, v: &View, left: i32, right: i32, y: i32, index: u32) {
    let t = v.t + index as f32 * 6.7;
    let p = (t / 17.4).fract();
    let x = mix(left, right, 1. - (2. * p - 1.).abs());
    person_small(f, &Person::nth(index), Act::Walk, t, x, y, p > 0.5);
}

// The keeper notices the red scarf pointing and answers across the water.
// Keep a clear run between the two hanging lamps for the return walk.
fn keeper(f: &mut Frame, v: &View, start: i32, end: i32, y: i32) {
    let beat = v.t.rem_euclid(13.2);
    let going = beat < 3.6;
    let back = (6.1..9.7).contains(&beat);
    let p = span(beat, 0., 3.6) - span(beat, 6.1, 9.7);
    let x = mix(start, end, p);
    let act = if going || back {
        Act::Walk
    } else if beat < 6.1 {
        Act::Wave
    } else {
        Act::Stand
    };
    f.rect(x - 4, y, 9, 1, PINK_1);
    person(f, &Person::nth(7), act, v.t * 0.68, x, y, back);
}

fn light(f: &mut Frame, v: &View, x: i32, y: i32, left: bool) {
    let look = Look {
        lit: v.open > 0.72,
        swap: Some(&OAK),
        ..Look::default()
    };
    let (post, hook, lower) = if left {
        (x + 8, x, "nl")
    } else {
        (x, x + 8, "ln")
    };
    let rows = &["__", lower];
    blocks::build(f, rows, x, y, 8, &look);
    f.rect(post + 2, y - 13, 4, 5, PINK_1);
    f.rect(post + 2, y - 13, 1, 5, WOOD_3);
    f.rect(hook + 3, y - 13, 2, 6, PINK_1);
    blocks::cast_with(f, rows, x, y, 8, &look);
    if look.lit {
        lagoon::shine(f, v, (hook + 4, y + 5), 3, 18, lagoon::Light::Lamp);
    }
}

pub(super) fn front(f: &mut Frame, v: &View) {
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    let (dx, dy) = v.drift;
    if v.panorama() {
        if v.w >= 740 {
            ferry(f, v);
        }
        landing(f, v);
        return;
    }
    if !v.wide() {
        if v.small() {
            return;
        }
        let y = gy + 8;
        let left = gx - 60;
        crossing(f, (left, y), (gx - 28, y), 8);
        walk(f, v, left + 3, left + 28, y, 7);
        return;
    }
    // A wide, low centre span lets the gate's reflection through. Both
    // flights change level behind the islets so the steps stay connected.
    let left = (gx - 72 + dx / 2).max(8);
    let y = gy + 32 + dy / 2;
    let first = (left + 16, y - 8);
    let pier = (left + 56, y);
    let last = (left + 160, y);
    let inlet = ((left + 160 + wx - 52) / 2, y - 8);
    crossing(f, (left, gy + 8), (gx - 40, gy + 8), 8);
    crossing(f, (left, gy + 8), first, 8);
    crossing(f, first, pier, 8);
    crossing(f, pier, last, 8);
    crossing(f, last, inlet, 8);
    crossing(f, inlet, (wx - 42, wy + 8), 8);
    patch(f, v, first, false);
    patch(f, v, pier, true);
    patch(f, v, last, false);
    if inlet.0 > last.0 + 25 {
        patch(f, v, inlet, true);
    }
    light(f, v, left + 64, y, false);
    light(f, v, left + 136, y, true);
    keeper(f, v, left + 86, left + 127, y);
    if v.dawn {
        walk(f, v, left + 24, left + 39, y - 8, 3);
        walk(f, v, last.0 + 12, inlet.0 - 8, y - 8, 8);
    }
    if wx + 76 < v.w {
        crossing(f, (wx + 48, wy + 8), (wx + 72, wy + 16), 8);
        patch(f, v, (wx + 64, wy + 16), true);
    }
}

// The two ends of the ring turn towards the viewer, leaving the central
// channel open where the site floats its inventory over the water.
fn landing(f: &mut Frame, v: &View) {
    let (gx, gy) = v.gate;
    let (wx, wy) = v.yard;
    let end = (gx + 64).min(v.w / 2 - 78);
    if v.h < 166 {
        let length = if v.w < 470 { 56 } else { 72 };
        crossing(f, (gx + 40, gy), (gx + length, gy), 8);
        keeper(f, v, gx + 43, gx + length - 7, gy);
        return;
    }
    let y = gy + 24 + v.drift.1 / 2;
    let left = gx - 64;
    let first = (gx - 48, y);
    let last = (end, y);
    crossing(f, (left, gy + 8), (gx - 32, gy + 8), 8);
    crossing(f, (left, gy + 8), first, 8);
    crossing(f, first, last, 8);
    patch(f, v, first, false);
    patch(f, v, last, true);
    light(f, v, first.0 + 16, y, false);
    keeper(f, v, first.0 + 40, end - 18, y);

    let right = (v.w / 2 + 84).max(wx - 100);
    if right + 56 < wx {
        let last = (right, wy + 24);
        crossing(f, last, (wx - 40, wy + 8), 8);
        patch(f, v, last, false);
        light(f, v, right + 16, wy + 16, true);
    }
}

// A small ferry stop occupies the extra span of water on broad screens.
// Its cargo and hanging light face the approaching travellers.
const FERRY: &[&str] = &[
    "       MM",
    "      MMLL",
    "    __LLLLL",
    "    n  l V ",
    " f C * l  *",
    "ggggggggggg",
    "  mcbmccsm ",
];

fn ferry(f: &mut Frame, v: &View) {
    let (wx, wy) = v.yard;
    let x = wx + (v.w * 22 / 100 + 16) / 2;
    let y = wy + 8;
    let look = Look {
        time: v.t,
        lit: v.open > 0.9,
        ..Look::default()
    };
    crossing(f, (wx + 48, wy + 4), (x - 16, y), 4);
    blocks::build(f, FERRY, x - 22, y + 8, 4, &look);
    blocks::cast_with(f, FERRY, x - 22, y + 8, 4, &look);
    lagoon::mirror(f, v, (x, y + 8), 42, 18);
    if look.lit {
        lagoon::shine(f, v, (x - 4, y + 8), 3, 21, lagoon::Light::Lamp);
    }
}
