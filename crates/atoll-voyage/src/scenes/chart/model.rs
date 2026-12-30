//! Fold up the selected chart symbol into a little block diorama.
//! The facades use the same eight-pixel tiles as the other island views.
use super::{Map, Point, islands};
use crate::world::blocks::{self, Look};

mod life;
mod plans;
use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{out_back, smooth, span, wave},
    ink::*,
};

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, focus: &[f32; 9]) {
    for (i, &phase) in focus[..6].iter().enumerate() {
        let open = smooth(span(phase, 0.12, 1.0));
        if open <= 0.0 {
            continue;
        }
        let (x, cy) = map.island(i);
        let rows = plans::facade(i, map.area.h);
        let low = rows.len() == 5;
        let height = 8 * rows.len() as i32;
        let base_height = if low { 20 } else { 28 };
        // Start at the foot of the map symbol. The new foundations must
        // meet the old shore before the taller facade needs extra space.
        let floor = (height - base_height) / 2;
        let y = cy - 10 + ((floor + 10) as f32 * out_back(open)).round() as i32;
        f.lamp(x, cy, 112, (open * 236.0) as u8);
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
            life::details(f, (x, y), i, t, phase, height);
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

/// In a close-up the paper receives the ambient shade, including the route
/// dots that normally shine through the ink. The model has its own lamplight.
pub(super) fn shade_map(f: &mut Frame, focus: &[f32; 9]) {
    if light(focus) > 0.08 {
        for y in 0..f.h() {
            for pixel in f.row(y) {
                *pixel &= !GLOW;
            }
        }
    }
}

pub(super) fn light(focus: &[f32; 9]) -> f32 {
    smooth(focus[..6].iter().copied().fold(0.0_f32, f32::max))
}
