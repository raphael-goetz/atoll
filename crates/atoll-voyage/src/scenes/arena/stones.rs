//! Solid tiles at rest. In flight, project the old and new sides of the
//! cube onto whole columns, meeting at a vertical edge under the footlights.

use crate::world::blocks;
use atoll_tide::{Frame, GLOW, ease, ink::*};

use super::{Arena, UPDATE, view::View};

pub(super) fn draw(f: &mut Frame, v: &View, arena: &Arena) {
    let wave = ease::span(f32::from(UPDATE - arena.update), 0., 60.) * 350. - 175.;
    let destinations = arena.play.game.tiles();
    for (i, tile) in arena.tiles().into_iter().enumerate() {
        let w = tile.width.round() as i32;
        let x = v.x(tile.x);
        let y = v.floor - tile.height.round() as i32;
        if w <= 0 || x + 12 < 0 || x - 12 >= f.w() {
            continue;
        }
        if let Some(change) = &arena.change
            && tile.turn > 0.
            && tile.turn < 1.
        {
            let (sine, cosine) = (tile.turn * std::f32::consts::FRAC_PI_2).sin_cos();
            let a = (tile.width * cosine).round() as i32;
            let b = (tile.width * sine).round() as i32;
            let left = x - (a + b) / 2;
            face(f, change.stones[i].face, left, y, a);
            face(f, destinations[i].face, left + a, y, b);
            if a > 1 && b > 1 {
                f.rect(left + a - 1, y + 1, 1, 14, INDIGO_2);
                f.rect(left + a, y, 1, 14, GOLD_1 | GLOW);
                let drop = ((tile.turn * 32. + i as f32 * 3.1) as i32 % 11) + 2;
                spark(f, left + a, y + 16 + drop, 1);
            }
        } else {
            face(f, tile.face, x - w / 2, y, w);
        }
        if arena.update > 0 && (wave - tile.x).abs() < 15. {
            f.lamp(x, y, 27, 249);
            f.rect(x - w / 2, y, w, 2, WHITE_2 | GLOW);
            let shine = ((wave - tile.x + 15.) / 30.).clamp(0., 1.);
            spark(f, x, y - (shine * 19.) as i32, 2);
        }
    }
}

fn face(f: &mut Frame, which: char, x: i32, y: i32, width: i32) {
    let Some(sprite) = blocks::tile(which, 16) else {
        return;
    };
    if width == 16 {
        f.draw(sprite, x + 8, y + 15);
    } else {
        for col in 0..width {
            let u = (col * 16 + 8) / width;
            for row in 0..16 {
                let ink = sprite.get(u, row);
                if ink != 0 {
                    f.set(x + col, y + row, ink);
                }
            }
        }
    }
}

pub(super) fn spark(f: &mut Frame, x: i32, y: i32, r: i32) {
    f.rect(x - r, y, r * 2 + 1, 1, GOLD_2 | GLOW);
    f.rect(x, y - r, 1, r * 2 + 1, GOLD_3 | GLOW);
    f.set(x, y, WHITE_2 | GLOW);
}
