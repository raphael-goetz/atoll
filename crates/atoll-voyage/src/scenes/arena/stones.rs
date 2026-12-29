//! Solid tiles at rest. In flight, project the old and new sides of the
//! cube onto whole columns, meeting at a vertical edge under the footlights.

use crate::world::blocks;
use atoll_tide::{Frame, GLOW, How, Ink, ease, ink::*};

use super::{Arena, UPDATE, bot::DT, roles::Plank, view::View};

// Keep the playable faces a shade brighter than the same materials in
// the stands. The cool outline separates them from the gold light pools.
pub(super) const MOONLIT: [Ink; 256] = {
    let mut swap = [0; 256];
    let mut i = 0;
    while i < 256 {
        swap[i] = i as Ink;
        i += 1;
    }
    swap[LEAF_4 as usize] = LEAF_6;
    swap[LEAF_7 as usize] = LEAF_7 | GLOW;
    swap[WOOD_1 as usize] = PINK_1;
    swap[VIOLET_6 as usize] = VIOLET_8;
    swap[VIOLET_11 as usize] = VIOLET_16;
    swap[VIOLET_17 as usize] = VIOLET_19;
    swap
};

pub(super) fn draw(f: &mut Frame, v: &View, arena: &Arena) {
    if let Some(p) = arena.play.plank {
        bridge(f, v, p, arena.play.bots[p.actor].x);
    }
    let wave = ease::span(f32::from(UPDATE - arena.update), 0., 60.) * 350. - 175.;
    let destinations = arena.play.game.tiles();
    if arena.play.retreat_age < 33 && arena.change.is_none() {
        let age = f32::from(arena.play.retreat_age) * DT;
        for tile in &destinations {
            if tile.x.abs() == arena.play.radius + 8. {
                blocks::break_block(f, tile.face, v.x(tile.x) - 8, v.floor + 16, 16, age);
            }
        }
    }
    for (i, tile) in arena.tiles().into_iter().enumerate() {
        let w = tile.width.round() as i32;
        let x = v.x(tile.x);
        let y = v.floor - tile.height.round() as i32;
        if w <= 0 || x + 12 < 0 || x - 12 >= f.w() {
            continue;
        }
        if tile.height > 0. && (x + 8 <= 1 || x - 8 >= f.w() - 1) {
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
        if let Some(change) = &arena.change {
            let age = change.landed(i);
            if (0.0..7.0).contains(&age) {
                // A short paired puff marks each impact from the centre out.
                if age < 3. {
                    f.rect(x - 8, y, 16, 1, GOLD_3 | GLOW);
                    f.lamp(x, y, 14, 140);
                }
                for d in [-1, 1] {
                    let lift = (0.42 * age * (7. - age)) as i32;
                    f.rect(x + d * (6 + age as i32), y - lift, 2, 1, VIOLET_19 | GLOW);
                }
            }
        }
        if arena.update > 0 && (wave - tile.x).abs() < 15. {
            f.lamp(x, y, 27, 249);
            f.rect(x - w / 2, y, w, 2, WHITE_2 | GLOW);
            let shine = ((wave - tile.x + 15.) / 30.).clamp(0., 1.);
            spark(f, x, y - (shine * 19.) as i32, 2);
        }
    }
}

fn bridge(f: &mut Frame, v: &View, p: Plank, actor: f32) {
    let mid = p.surface.middle();
    let x = v.x(mid);
    let y = v.floor;
    if p.broken {
        blocks::break_block(f, 'p', x - 8, y + 16, 16, f32::from(p.age) * DT);
    } else if p.age < 8 {
        let u = ease::smooth(f32::from(p.age) / 8.);
        let from = actor + (mid - actor).signum() * 7.;
        let cx = v.x(ease::lerp(from, mid, u));
        let cy = y - 8 + (16. * u) as i32;
        let size = 6 + (u * 10.) as i32;
        if let Some(s) = blocks::tile('p', 16) {
            for i in 0..size {
                for j in 0..size {
                    f.set(
                        cx - size / 2 + i,
                        cy - size / 2 + j,
                        s.get(i * 16 / size, j * 16 / size),
                    );
                }
            }
        }
    } else {
        face(f, 'p', x - 8, y, 16);
        if p.age < 19 {
            let r = i32::from(p.age) - 8;
            f.lamp(x, y, 18, 180);
            for d in [-1, 1] {
                spark(f, x + d * (7 + r / 2), y - r, if r < 6 { 2 } else { 1 });
            }
        }
    }
}

fn face(f: &mut Frame, which: char, x: i32, y: i32, width: i32) {
    let Some(sprite) = blocks::tile(which, 16) else {
        return;
    };
    if width == 16 {
        f.draw_with(
            sprite,
            x + 8,
            y + 15,
            &How {
                swap: Some(&MOONLIT),
                ..How::default()
            },
        );
    } else {
        for col in 0..width {
            let u = (col * 16 + 8) / width;
            for row in 0..16 {
                let ink = sprite.get(u, row);
                if ink != 0 {
                    f.set(x + col, y + row, MOONLIT[ink as usize]);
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
