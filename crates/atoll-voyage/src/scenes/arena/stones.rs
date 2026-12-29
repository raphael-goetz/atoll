//! Stone, turf and the half-turn that swaps one for the other.
//! Re-project both faces into integer columns to keep the pixel grid intact.

use atoll_tide::{Frame, GLOW, ease, ink::*};

use super::{Arena, UPDATE, stage::Tile, view::View};

pub(super) fn draw(f: &mut Frame, v: &View, arena: &Arena) {
    let wave = ease::span(f32::from(UPDATE - arena.update), 0., 60.) * 350. - 175.;
    for (i, tile) in arena.tiles().into_iter().enumerate() {
        let half = tile.width * 0.5;
        let x = v.x(tile.x - half);
        let width = v.x(tile.x + half) - x;
        let y = v.y(tile.height);
        if width <= 0 {
            continue;
        }
        let lit = arena.update > 0 && (wave - tile.x).abs() < 15.;
        let flip = tile.turn > 0. && tile.turn < 1.;
        let (left, front) = if flip {
            turn(f, tile, x, y, width, i)
        } else {
            (x, width)
        };
        if front > 0 {
            if tile.face == 'g' {
                grass(f, left, y, front, i);
            } else {
                flagstone(f, left, y, front, i);
            }
        }
        if lit {
            f.lamp(x + width / 2, y, 27, 249);
            f.rect(x, y, width, 2, WHITE_2 | GLOW);
            let shine = ((wave - tile.x + 15.) / 30.).clamp(0., 1.);
            spark(f, x + width / 2, y - (shine * 19.) as i32, 2);
        }
    }
}

fn flagstone(f: &mut Frame, x: i32, y: i32, w: i32, i: usize) {
    let face = [VIOLET_16, VIOLET_14, VIOLET_16, VIOLET_16, VIOLET_14][i % 5];
    f.rect(x, y + 2, w, 10, INDIGO_1);
    f.rect(x, y, w, 10, VIOLET_4);
    f.rect(x + 1, y + 1, w - 1, 8, face);
    f.rect(x + 1, y + 1, w - 2, 1, VIOLET_18);
    f.rect(x, y, w, 1, VIOLET_19);
    if w >= 6 {
        f.rect(x + 1, y + 2, 1, 4, VIOLET_17);
        f.rect(x + w - 1, y + 3, 1, 6, VIOLET_11);
        f.rect(x + w - 3, y + 8, 2, 1, VIOLET_11);
        f.set(x + 1, y + 8, VIOLET_8);
        f.set(x + w - 1, y, VIOLET_16);
        f.set(x + w - 1, y + 1, VIOLET_11);
        f.rect(x + 1, y + 10, w - 2, 1, INDIGO_3);
        if i % 4 == 1 {
            f.rect(x + w - 4, y + 2, 2, 1, VIOLET_17);
            f.set(x + w - 3, y + 3, VIOLET_17);
        }
    }
}

fn grass(f: &mut Frame, x: i32, y: i32, w: i32, i: usize) {
    let h = [8, 10, 9, 7, 9][i % 5];
    f.rect(x + 1, y + 2, w - 1, h - 2, INDIGO_1);
    f.rect(x + 1, y + 3, w - 2, h - 4, INDIGO_6);
    f.rect(x, y, w, 4, LEAF_6);
    f.rect(x, y, w, 1, LEAF_8 | GLOW);
    f.rect(x + 1, y + 1, w - 2, 2, LEAF_7);
    if w >= 5 {
        f.rect(x + 2, y + 5, w / 2, h - 7, VIOLET_5);
        f.rect(x, y + 3, w - 1, 1, LEAF_4);
        f.rect(x + 1, y + 4, 2, 2, LEAF_1);
        f.rect(x + 2, y + 3, 2, 2, LEAF_4);
        f.rect(x + w - 2, y + 2, 1, 3, LEAF_3);
        f.set(x + w - 1, y + 3, LEAF_1);
        if i % 3 == 1 {
            f.rect(x + w / 2, y - 2, 1, 3, LEAF_7);
            f.set(x + w / 2 + 1, y - 1, LEAF_8);
        }
    }
}

fn turn(f: &mut Frame, tile: Tile, x: i32, y: i32, w: i32, i: usize) -> (i32, i32) {
    let (sine, cosine) = (tile.turn * std::f32::consts::PI).sin_cos();
    let front = (cosine.abs() * w as f32).round() as i32;
    let side = (sine * 7.).round() as i32;
    let left = x + (w - front - side) / 2;
    let edge = if cosine > 0. { left + front } else { left };
    let depth = if tile.face == 'g' { 7 } else { 10 };
    f.rect(edge, y, side, depth + 1, INDIGO_3);
    f.rect(edge, y + 1, side, depth - 2, VIOLET_5);
    f.rect(edge, y, side, 1, VIOLET_18);
    if side >= 3 {
        f.rect(edge + 1, y + 1, side - 2, depth - 3, VIOLET_8);
        f.rect(edge + 1, y + 1, side - 2, 1, VIOLET_15);
    }
    if sine > 0.38 {
        let mid = edge + side / 2;
        let py = y + depth / 2;
        f.lamp(mid, py, 12, 125);
        f.set(mid, py, GOLD_2 | GLOW);
        if side >= 6 {
            f.rect(mid - 1, py, 3, 1, GOLD_1 | GLOW);
            f.rect(mid, py - 2, 1, 5, GOLD_3 | GLOW);
            f.set(mid, py, WHITE_2 | GLOW);
        }
        let offset = (tile.turn * 47. + i as f32 * 3.1) as i32 % 11;
        spark(
            f,
            mid - 3 + offset,
            y + depth + offset + 4,
            1 + (i % 2) as i32,
        );
    }
    (if cosine > 0. { left } else { left + side }, front)
}

pub(super) fn spark(f: &mut Frame, x: i32, y: i32, r: i32) {
    f.rect(x - r, y, r * 2 + 1, 1, GOLD_2 | GLOW);
    f.rect(x, y - r, 1, r * 2 + 1, GOLD_3 | GLOW);
    f.set(x, y, WHITE_2 | GLOW);
}
