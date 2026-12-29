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
    "vvvbbbbbvvv",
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
    "   b       ",
    "  rrr      ",
    " rrrrr lppp",
    "rrrrrrrl  n",
    " lwowl l   ",
    " lwwwl l ff",
    "BlwDwl l B ",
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

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, focus: &[f32; 9]) {
    for (i, &phase) in focus[..6].iter().enumerate() {
        let open = smooth(span(phase, 0.12, 1.0));
        if open <= 0.0 {
            continue;
        }
        let (x, cy) = map.island(i);
        let rows = if i == 3 && map.area.h < 124 {
            SHORT_TOWER
        } else {
            SITES[i]
        };
        let height = 8 * rows.len() as i32;
        let y = cy + (height - 28) / 2 + (9.0 * (1.0 - out_back(open))) as i32;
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
        base(f, (x, y), i, open, t);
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
                (-43, -50),
                (-26, -50),
                (-34, if height == 80 { -42 } else { -34 }),
                (-35, -42),
                (-26, -50),
            ][i];
            islands::banner(f, (x + banner.0, y + banner.1), i, t);
        }
    }
}

fn base(f: &mut Frame, (x, y): Point, i: usize, open: f32, t: f32) {
    let harbour = i == 5;
    let extent = (smooth(span(open, 0.0, 0.32)) * 6.0).ceil() as i32;
    if extent == 0 {
        return;
    }
    let front = y + 12;
    let water = front + 16;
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
            f.rect(u + 2 * d, foot - d, 8, 16, ink);
        }
        let face = if harbour {
            "pl"
        } else if j % 3 == 0 {
            "gm"
        } else {
            "gs"
        };
        let (top, low) = face.split_at(1);
        blocks::build(f, &[top, low], u, foot + 16, 8, &Look::default());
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
    let pace = (wave(t, 4.7) * 5.0).round() as i32;
    match i {
        0 => {
            for j in 0..6 {
                let p = (t * 0.49 + j as f32 / 6.0).fract();
                let dx = (wave(t + j as f32 * 2.7, 3.8) * 10.0) as i32;
                f.rect(x + dx, y - 8 - (p * 31.0) as i32, 2, 2, SKY_10 | GLOW);
            }
        }
        1 => {
            let bx = x + pace + (wave(t, 1.6) * 6.0) as i32;
            let by = y + 2 - (wave(t, 0.8).abs() * 9.0) as i32;
            f.rect(bx, by, 4, 4, GOLD_2 | GLOW);
            f.rect(bx, by, 2, 2, WHITE_2 | GLOW);
        }
        2 => islands::smoke(f, (x - 10, y - 64), t),
        3 => {
            f.beam(
                x + 6,
                y - height + if height == 80 { 28 } else { 20 },
                t * 0.71,
                0.16,
                100,
                230,
            );
            f.lamp(
                x + 6,
                y - height + if height == 80 { 28 } else { 20 },
                33,
                240,
            );
        }
        4 => {
            islands::mill(f, (x + 6, y - 34), 20, t);
            for j in 0..5 {
                let px = x + 17 + 4 * j;
                f.rect(px, y, 2, 6, ORANGE_3);
                f.rect(px - 1, y - 2, 3, 5, GOLD_2);
            }
        }
        _ => {
            let rx = x + 18 + pace;
            let ry = y + 27 + wave(t, 2.1).round() as i32;
            f.draw(&RESCUE, rx, ry);
            f.rect(rx - 7, ry + 1, 14, 1, SKY_10);
        }
    }
    for dir in [-1, 1] {
        let visitor = Person::nth((i as u32 + u32::from(dir > 0) * 3) % 7);
        let action = match (i, dir) {
            (1, _) => Act::Run,
            (2, 1) => Act::Hammer,
            (5, 1) => Act::Fish,
            (4, -1) => Act::Carry,
            (_, 1) => Act::Wave,
            _ => Act::Point,
        };
        let walk = if i == 1 { pace } else { 0 };
        let px = x + walk + dir * ((phase - 0.8) * 85.0).round() as i32;
        let py = y + 9;
        f.rect(px - 5, py - 1, 10, 2, if i == 5 { WOOD_2 } else { LEAF_3 });
        folk::person(f, &visitor, action, t + dir as f32 * 0.29, px, py, dir > 0);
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
