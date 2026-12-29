//! Fold up the selected chart symbol into a little block diorama.
//! The facades use the same eight-pixel tiles as the other island views.
use super::{Map, Point, islands};
use crate::{
    art::chart::RESCUE,
    folk::{self, Act, Person},
    world::blocks::{self, Look},
};
use atoll_tide::{
    Frame, GLOW, Ink, bayer,
    ease::{out_back, smooth, span, wave},
    ink::*,
};

const GATE: &[&str] = &[
    "     y     ",
    "   qqqqq   ",
    " MMqPPPqMM ",
    "MMMqPPPqMMM",
    " MMqPPPqMM ",
    " lnqPPPqnl ",
    "*l qqqqq l*",
];
const ARENA: &[&str] = &[
    "b b     b b",
    "bbb b b bbb",
    "vovbbbbbvov",
    "vRvbbbbbvUv",
    "vnvb   bvnv",
    "bbbl   lbbb",
];
const TOWN: &[&str] = &[
    "    c      ",
    "   rrr   pp",
    "  rrrrr  ln",
    " rrrrrrr l ",
    "  wowow  l ",
    " RwRwRwR l ",
    "  l k l  l ",
    "B l C l Bll",
];
const TOWER: &[&str] = &[
    "      y    ",
    "     uuu   ",
    "    uuuuu  ",
    "     ooo   ",
    "    _uuu_  ",
    " LL  www   ",
    "LLL  uou   ",
    " Lu uwwwu  ",
    " uuuuuwuu  ",
    " lwolwDww *",
];
const MILL: &[&str] = &[
    "      r    ",
    "     rrr   ",
    "    rrrrr  ",
    " LL  www   ",
    "LLL  wlw   ",
    " LL  www   ",
    " lr lwowwl ",
    "rrr lwDwwl*",
];
const PORT: &[&str] = &[
    "        R  ",
    "   rr   l  ",
    "  rrrr plpp",
    " rrrrrr l n",
    " lwowwl l  ",
    " lwwwEl l f",
    "BlwwwDl l B",
];
const SHORT_TOWER: &[&str] = &[
    "     uuu   ",
    "    uuuuu  ",
    "     ooo   ",
    " LL  uuu   ",
    "LLL  www   ",
    " Lu uuwuu  ",
    " lwolwDww *",
];
const SITES: [&[&str]; 6] = [GATE, ARENA, TOWN, TOWER, MILL, PORT];

// On the shortest cards use five-storey silhouettes and a single foundation
// course. The masonry and people stay at the same scale as on the big chart.
const LOW: [&[&str]; 6] = [
    &[
        "   qqqqq   ",
        " MMqPPPqMM ",
        " MMqPPPqMM ",
        " lnqPPPqnl ",
        " l qqqqq l ",
    ],
    &[
        " b b   b b ",
        " bRbbbbbUb ",
        " bobbbbbob ",
        " bnb   bnb ",
        " bbl   lbb ",
    ],
    &[
        "   rrr  pp ",
        "  rrrrr ln ",
        "  wowow l  ",
        " RwRwRwRl  ",
        " Bl C l B  ",
    ],
    &[
        "    uuuuu  ",
        "     ooo   ",
        " LL  uuu   ",
        " Lu uwwwu  ",
        " lwolwDww  ",
    ],
    &[
        "     rrr   ",
        " LL rrrrr  ",
        " LL  wlw   ",
        " lr lwowl  ",
        " rrrlwDwl* ",
    ],
    &[
        "  rrr      ",
        " rrrrr plp ",
        " lwowl  ln ",
        " lwwEl  l  ",
        "BlwwDl  lB ",
    ],
];

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, focus: &[f32; 9]) {
    for (i, &phase) in focus[..6].iter().enumerate() {
        let open = smooth(span(phase, 0.12, 1.0));
        if open <= 0.0 {
            continue;
        }
        let (x, cy) = map.island(i);
        let low = map.area.h < 104;
        let rows = if low {
            LOW[i]
        } else if i == 3 && map.area.h < 124 {
            SHORT_TOWER
        } else {
            SITES[i]
        };
        let height = 8 * rows.len() as i32;
        let base_height = if low { 20 } else { 28 };
        let y = cy + (height - base_height) / 2 + (9.0 * (1.0 - out_back(open))) as i32;
        let shown = smooth(span(open, 0.2, 0.91));
        let count = rows
            .iter()
            .flat_map(|row| row.bytes())
            .filter(|&b| b != b' ')
            .count();
        let look = Look {
            time: t,
            shown: if shown >= 1.0 {
                usize::MAX
            } else {
                (shown * count as f32) as usize
            },
            lit: open > 0.67,
            ..Look::default()
        };
        base(f, (x, y), i, open, t, low);
        let left = x - 46;
        // Project the roofs and shaded right faces four pixels back from
        // the front of each tile. Only already erected blocks cast a side.
        depth(f, rows, left, y, look.shown);
        blocks::build(f, rows, left, y, 8, &look);
        blocks::cast_with(f, rows, left, y, 8, &look);
        if shown >= 1.0 {
            details(f, (x, y), i, t, phase, height);
            // The pennant is pegged to a parapet, roof or tree crown.
            let banner = [
                (-35, -42),
                (-43, -46),
                (-26, -50),
                (-34, if height == 80 { -42 } else { -34 }),
                (-35, -42),
                (-26, -50),
            ][i];
            let (dx, dy) = if low { (-35, -29) } else { banner };
            islands::banner(f, (x + dx, y + dy), i, t);
        }
    }
}

fn base(f: &mut Frame, (x, y): Point, i: usize, open: f32, t: f32, low: bool) {
    let harbour = i == 5;
    let columns = if low { 5.0 } else { 6.0 };
    let extent = (smooth(span(open, 0.0, 0.32)) * columns).ceil() as i32;
    if extent == 0 {
        return;
    }
    let front = y + 12;
    let depth = if low { 8 } else { 16 };
    let water = front + depth;
    for k in 0..4 {
        let n = extent * 8 - k * 3;
        let shift = (wave(t * 1.6 + k as f32, 5.3) * 3.0) as i32;
        f.rect(
            x - n + shift,
            water + k * 2,
            2 * n,
            1,
            [SKY_9, SKY_5, SKY_2, SKY_5][k as usize],
        );
    }
    for j in -extent..extent {
        let u = x + j * 8 - 6;
        let drop = i32::from(j == -extent || j == extent - 1) * 4;
        let foot = front - drop;
        let ink = if harbour { WOOD_2 } else { INDIGO_11 };
        for d in 0..7 {
            f.rect(u + 2 * d, foot - d, 8, depth, ink);
        }
        let face = if harbour {
            "pl"
        } else if j % 3 == 0 {
            "gm"
        } else {
            "gs"
        };
        let (top, bottom) = face.split_at(1);
        let courses = [top, bottom];
        blocks::build(
            f,
            &courses[..(depth / 8) as usize],
            u,
            foot + depth,
            8,
            &Look::default(),
        );
    }
    for row in (0..6).rev() {
        for j in -extent..extent {
            if (row == 5 || row == 0) && (j == -extent || j == extent - 1) {
                continue;
            }
            let u = x + j * 8 - 6 + row * 2;
            let v = front - row * 4 - 4;
            let path = (-1..1).contains(&j);
            let (top, rim, side) = if harbour {
                (WOOD_5, WOOD_3, WOOD_2)
            } else if path {
                (WOOD_8, WOOD_5, WOOD_4)
            } else if (j + row) % 3 == 0 {
                (LEAF_6, LEAF_7, LEAF_3)
            } else {
                (LEAF_7, LEAF_7, LEAF_4)
            };
            f.rect(u, v, 8, 4, top);
            f.rect(u, v, 8, 1, rim);
            f.rect(u + 7, v + 1, 1, 3, side);
            if j % 3 == 1 {
                f.rect(u + 2, v + 2, 2, 1, side);
            }
        }
    }
}

fn shade(code: u8) -> Option<(Ink, Ink)> {
    match code {
        b'r' => Some((RED_8, RED_2)),
        b'u' => Some((SKY_8, BLUE_8)),
        b'w' | b'o' => Some((WHITE_2, VIOLET_11)),
        b'L' => Some((LEAF_7, LEAF_1)),
        b'M' => Some((PINK_11, PINK_4)),
        b'p' | b'l' | b'B' | b'k' | b'D' => Some((WOOD_5, WOOD_1)),
        b'q' | b'v' | b'b' | b'c' => Some((VIOLET_18, INDIGO_7)),
        _ => None,
    }
}

fn depth(f: &mut Frame, rows: &[&str], left: i32, y: i32, shown: usize) {
    let mut budget = shown;
    for (j, row) in rows.iter().rev().enumerate() {
        for (k, code) in row.bytes().enumerate() {
            if code == b' ' {
                continue;
            }
            if budget == 0 {
                return;
            }
            budget -= 1;
            let Some((roof, wall)) = shade(code) else {
                continue;
            };
            let (u, v) = (left + k as i32 * 8, y - (j as i32 + 1) * 8);
            for z in 1..=4 {
                f.rect(u + z * 2, v - z, 8, 1, roof);
                f.rect(u + 6 + z * 2, v - z, 2, 8, wall);
            }
        }
    }
}

fn details(f: &mut Frame, (x, y): Point, i: usize, t: f32, phase: f32, height: i32) {
    let low = height == 40;
    let pace = (wave(t, 4.7) * 5.0).round() as i32;
    match i {
        0 => {
            for j in 0..6 {
                let p = (t * 0.49 + j as f32 / 6.0).fract();
                let dx = (wave(t + j as f32 * 2.7, 3.8) * 10.0) as i32;
                f.rect(
                    x + dx,
                    y - 8 - (p * if low { 23.0 } else { 31.0 }) as i32,
                    2,
                    2,
                    SKY_10 | GLOW,
                );
            }
        }
        1 => {
            // The ball travels from boot to boot. Each crossing is one arc.
            let flight = (t / 0.92).rem_euclid(2.0);
            let p = (flight - 1.0).abs();
            let bx = x + pace + (24.0 * p).round() as i32 - 12;
            let by = y + 5 - (51.0 * p * (1.0 - p)).round() as i32;
            f.rect(bx - 2, y + 7, 5, 1, WOOD_4);
            f.rect(bx - 2, by - 3, 5, 5, ORANGE_1);
            f.rect(bx - 2, by - 3, 4, 4, GOLD_2 | GLOW);
            f.rect(bx - 2, by - 3, 2, 2, WHITE_2 | GLOW);
            for dx in [-35, 29] {
                blocks::build(f, &["b"], x + dx, y + 9, 8, &Look::default());
            }
        }
        2 => {
            if !low {
                islands::smoke(f, (x - 10, y - height), t);
            }
            // An iron anvil on a wooden stump, against the workbench.
            f.rect(x + 2, y + 4, 7, 5, WOOD_2);
            f.rect(x + 4, y, 4, 5, INDIGO_11);
            f.rect(x, y - 2, 11, 3, INDIGO_2);
            f.rect(x, y - 3, 11, 1, VIOLET_19);
        }
        3 => {
            let glass = y - height
                + match height {
                    80 => 28,
                    56 => 20,
                    _ => 12,
                };
            f.beam(x + 6, glass, t * 0.71, 0.16, 100, 230);
            f.lamp(x + 6, glass, 33, 240);
        }
        4 => {
            if low {
                islands::mill(f, (x + 6, y - 20), 14, t);
            } else {
                islands::mill(f, (x + 6, y - 34), 20, t);
            }
            for j in 0..5 {
                let px = x + 17 + 4 * j;
                f.rect(px, y, 2, 6, ORANGE_3);
                f.rect(px - 1, y - 2, 3, 5, GOLD_2);
            }
        }
        _ => berth(f, x, y, low, t),
    }
    for dir in [-1, 1] {
        let visitor = match (i, dir) {
            (1, _) => Person::team(u32::from(dir > 0), dir < 0),
            (5, 1) => Person::nth(0),
            _ => Person::nth((i as u32 + u32::from(dir > 0) * 3) % 7),
        };
        let action = match (i, dir) {
            (1, _) => Act::Run,
            (2, 1) => Act::Hammer,
            (5, 1) => Act::Carry,
            (4, -1) => Act::Carry,
            (_, 1) => Act::Wave,
            _ => Act::Point,
        };
        let walk = match (i, dir) {
            (1, _) => pace,
            (5, 1) => 11,
            _ => 0,
        };
        let px = x + walk + dir * ((phase - 0.8) * 85.0).round() as i32;
        let py = y + 9;
        f.rect(px - 5, py - 1, 10, 2, if i == 5 { WOOD_2 } else { LEAF_3 });
        folk::person(f, &visitor, action, t + dir as f32 * 0.29, px, py, dir > 0);
    }
}

fn berth(f: &mut Frame, x: i32, y: i32, low: bool, t: f32) {
    let water = y + if low { 20 } else { 28 };
    // Recess the water between two tied piers. The rescue cutter moves in
    // the slip while the square lifebuoy stays fixed to the boathouse.
    for (dx, dy, w, h, c) in [
        (-29, -15, 10, 10, RED_5),
        (-26, -15, 4, 10, WHITE_2),
        (-29, -12, 10, 4, WHITE_2),
        (-27, -13, 6, 6, WOOD_2),
        (-26, -12, 4, 4, WOOD_4),
    ] {
        f.rect(x + dx, y + dy, w, h, c);
    }
    let left = x - 5;
    let top = water - 10;
    f.rect(left, top, 28, 11, SKY_3);
    f.rect(left, top + 3, 28, 9, SKY_5);
    for k in 0..3 {
        let shift = (wave(t + k as f32 * 0.85, 3.4) * 5.0) as i32;
        f.rect(left + 9 + shift, top + 5 + k * 3, 11, 1, SKY_9);
    }
    for dx in [left - 3, left + 27] {
        f.rect(dx, top - 4, 4, 16, WOOD_1);
        f.rect(dx, top - 4, 2, 15, WOOD_3);
        f.rect(dx, top - 4, 4, 2, WOOD_8);
        f.rect(dx, top + 1, 4, 2, WOOD_6);
    }
    let rx = x + 9 + (wave(t, 5.2) * 4.0) as i32;
    let ry = water + wave(t, 2.1).round() as i32;
    f.draw(&RESCUE, rx, ry);
    f.rect(rx - 7, ry + 1, 14, 1, SKY_10);
    if wave(t, 2.4) > 0.53 {
        f.lamp(rx, ry - 9, 11, 173);
        f.rect(rx - 1, ry - 10, 2, 2, GOLD_3 | GLOW);
    }
}

/// Dim the paper without tinting the liquid dawn light or the model.
pub(super) fn shade_map(f: &mut Frame, focus: &[f32; 9]) {
    let open = focus[..6].iter().copied().fold(0.0_f32, f32::max);
    if open <= 0.04 {
        return;
    }
    let dark = (smooth(open) * 16.0) as u8;
    for y in 0..f.h() {
        for (x, pixel) in f.row(y).iter_mut().enumerate() {
            if bayer(x as i32, y) >= dark {
                continue;
            }
            *pixel = match *pixel & !GLOW {
                SKY_1 | SKY_2 => SKY_1,
                SKY_5 | SKY_7 | SKY_9 | SKY_10 | GOLD_2 => SKY_3,
                LEAF_1..=LEAF_8 => STONE_3,
                INDIGO_14 | VIOLET_14..=VIOLET_19 | WOOD_8 => INDIGO_11,
                _ => INDIGO_2,
            };
        }
    }
}
