//! The islands stay put while the stones between them change games.

use crate::art::arena::{ISLAND, STAND_BLUE, STAND_RED, TOWER};
use atoll_tide::{Frame, GLOW, How, Ink, ease, ink::*};

use super::{
    Arena, UPDATE,
    bot::team,
    stage::{EDGE, Game, HILL},
    view::View,
};

pub(super) const TEAM: [[Ink; 4]; 2] = [
    [RED_2, RED_5, RED_7, RED_8],
    [BLUE_8, BLUE_12, BLUE_15, BLUE_18],
];

pub(super) fn stage(f: &mut Frame, v: &View, arena: &Arena) {
    for side in 0..2 {
        stand(f, v, arena, side);
    }
    let m = &arena.play;
    let wave = ease::span(f32::from(UPDATE - arena.update), 0., 60.) * 350. - 175.;
    for (i, tile) in arena.tiles().into_iter().enumerate() {
        let half = tile.width * 0.5;
        let mut left = tile.x - half;
        let mut right = tile.x + half;
        if m.game == Game::Ring && arena.change.is_none() {
            left = left.max(-m.radius);
            right = right.min(m.radius);
        }
        let x = v.x(left);
        let width = v.x(right) - x;
        if width <= 0 {
            continue;
        }
        let y = v.y(tile.height);
        let shiny = arena.update > 0 && (wave - tile.x).abs() < 15.;
        let mut top = if tile.turf { LEAF_8 } else { VIOLET_19 };
        if shiny {
            top = WHITE_2 | GLOW;
        }
        let face = if tile.turf {
            LEAF_6
        } else if i % 3 == 0 {
            VIOLET_16
        } else {
            VIOLET_14
        };
        let depth = if tile.turf { 6 } else { 10 };
        f.rect(x, y + 2, width, depth, INDIGO_1);
        f.rect(x, y, width, depth, VIOLET_4);
        f.rect(x + 1, y + 1, width - 1, depth - 2, face);
        f.rect(
            x + 1,
            y + 1,
            width - 2,
            1,
            if tile.turf { LEAF_7 } else { VIOLET_18 },
        );
        f.rect(x, y, width, 1, top);
        f.rect(x + 1, y + 2, 1, 3, VIOLET_17);
        if tile.turf {
            f.rect(x + 2, y + 4, width - 3, 3, INDIGO_6);
            f.rect(x + 3, y + 4, width - 4, 1, LEAF_3);
            f.rect(x + 2, y + 3, 3, 2, LEAF_4);
            f.rect(x + width / 2, y + 6, 3, 2, INDIGO_3);
        } else {
            f.rect(x + width - 3, y + 6, 2, 2, VIOLET_11);
        }
        if shiny {
            f.lamp(x, y, 25, 245);
        }
    }
    if arena.change.is_some() {
        return;
    }
    match m.game {
        Game::Capture => {
            let x = v.x(-HILL);
            let w = v.x(HILL) - x;
            let y = v.floor;
            let c = m
                .cheer
                .filter(|c| c.age < 33)
                .map_or(GOLD_2, |c| TEAM[team(c.id)][3]);
            f.rect(x, y, w, 2, c | GLOW);
            for end in [x, x + w - 1] {
                f.rect(end - 1, y - 2, 3, 4, GOLD_2 | GLOW);
                f.set(end, y - 3, WHITE_2 | GLOW);
                f.lamp(end, y, 12, 125);
            }
        }
        Game::Ring => ring(f, v, m.radius),
        Game::Parkour => {
            for step in &super::stage::COURSE[1..5] {
                let x = v.x(step.left + 4.);
                let y = v.y(step.height);
                f.rect(x, y - 14, 1, 14, WOOD_3);
                f.rect(x + 1, y - 14, 7, 5, GOLD_1 | GLOW);
                f.rect(x + 1, y - 14, 5, 1, WHITE_2 | GLOW);
                f.set(x + 7, y - 12, INDIGO_9);
            }
            super::signage::bell(f, v.x(126.), v.y(60.) - 15, v.clock);
        }
    }
}

fn ring(f: &mut Frame, v: &View, radius: f32) {
    let edge = (v.scale * radius).round().max(1.) as i32;
    let center = v.x(0.);
    for dx in -edge..=edge {
        let arc = ((1.0 - (dx as f32 / edge as f32).powi(2)).max(0.).sqrt() * 12.) as i32;
        let x = center + dx;
        f.rect(x, v.floor - arc - 2, 1, 2, SKY_9 | GLOW);
        f.rect(x, v.floor + arc, 1, 2, TEAL_3 | GLOW);
        f.set(x, v.floor + arc, WHITE_3 | GLOW);
    }
    for x in [center - edge, center + edge] {
        f.lamp(x, v.floor, 25, 235);
        f.rect(x - 1, v.floor - 6, 3, 13, SKY_10 | GLOW);
        for i in 0..7 {
            let p = (v.clock * 0.9 + i as f32 * 0.13).fract();
            let u = (ease::wave(p + i as f32, 0.8) * 4.) as i32;
            f.rect(x + u, v.floor - (p * 31.) as i32, 1, 3, TEAL_3 | GLOW);
        }
    }
}

fn stand(f: &mut Frame, v: &View, arena: &Arena, side: usize) {
    let d = if side == 0 { -1 } else { 1 };
    let base = v.x(EDGE * d as f32);
    let y = v.floor;
    let clock = v.clock + side as f32 * 0.37;
    let how = How {
        flip: d > 0,
        ..How::default()
    };
    f.draw_with(&ISLAND, base + 24 * d, y + 41, &how);
    let pole = base + 4 * d;
    let bleacher = base + 38 * d;
    let carrier = arena
        .play
        .bots
        .iter()
        .enumerate()
        .any(|(id, b)| b.flag && team(id) != side);
    f.rect(pole - 1, y - 85, 3, 48, PINK_1);
    f.rect(pole, y - 85, 1, 48, WOOD_3);
    f.rect(pole - 2, y - 86, 5, 5, GOLD_1 | GLOW);
    f.rect(pole - 2, y - 86, 3, 3, GOLD_3 | GLOW);
    if side == 0 || v.exit == 0. {
        banner(f, pole, y - 77, -d, side, clock);
    }
    // The small horizontal pennant is the stealable one. Keep the hanging
    // house colours on the tower so the bases stay readable during a raid.
    if !carrier && arena.play.game == Game::Capture && (side == 0 || v.exit == 0.) {
        for i in 1..16 {
            let rise = (ease::wave(clock - i as f32 * 0.04, 1.3) * 1.5).round() as i32;
            f.rect(
                pole + d * i,
                y - 84 + rise,
                1,
                8 - i / 2,
                TEAM[side][2] | GLOW,
            );
        }
    }
    festoon(f, bleacher, y, clock);
    f.draw_with(&TOWER, base + 6 * d, y - 1, &how);
    f.lamp(pole, y - 9, 24, 205);
    f.lamp(pole, y - 25, 17, 139);
    let strip = if side == 0 { &STAND_RED } else { &STAND_BLUE };
    let idle = (clock * 7.) as usize % 37;
    let wave = arena
        .play
        .cheer
        .filter(|c| c.age < 75 && team(c.id) == side);
    let index = if let Some(cheer) = wave {
        1 + usize::from(cheer.age) / 5
    } else if idle < 4 {
        16 + idle
    } else {
        0
    };
    f.draw_with(strip.at(index), bleacher, y - 1, &how);
    torch(f, base - 13 * d, y, clock);
    let hand = bleacher + 19 * d;
    let tip = y - 38 - if (2..7).contains(&index) { 3 } else { 0 };
    f.line(hand, y - 26, hand + 2 * d, tip, WOOD_4);
    for u in 0..7 {
        let rise = (ease::wave(clock - u as f32 * 0.05, 1.3) * 1.6) as i32;
        f.rect(hand + (u + 2) * d, tip + rise, 1, 5 - u / 2, TEAM[side][2]);
    }
    for n in 0..5 {
        let p = (clock / (5.5 + n as f32 * 0.6) + n as f32 * 0.23).fract();
        let x = base + (n * 12 + (ease::wave(clock + n as f32, 2.4) * 5.) as i32) * d;
        let leaf_y = y + 18 + (p * p * 69.) as i32;
        f.rect(x, leaf_y, 2, 1, LEAF_4);
        f.set(x + 1, leaf_y - 1, LEAF_7);
    }
}

fn festoon(f: &mut Frame, x: i32, y: i32, t: f32) {
    for u in [x - 21, x + 21] {
        f.rect(u - 1, y - 69, 3, 65, PINK_1);
        f.rect(u, y - 68, 1, 56, RED_3);
        f.rect(u - 2, y - 72, 5, 5, RED_2);
        f.rect(u - 1, y - 72, 3, 2, GOLD_1);
        f.set(u - 1, y - 72, GOLD_3);
    }
    let sag = |u: i32| y - 60 - (u * u * 8) / 441;
    for u in -21..=21 {
        f.rect(x + u, sag(u), 1, 2, PINK_1);
        if u % 3 != 0 {
            f.set(x + u, sag(u), WOOD_3);
        }
    }
    for u in [-14, 0, 14] {
        let sway = (ease::wave(t + u as f32 * 0.021, 3.8) * 2.).round() as i32;
        let a = x + u + sway;
        let b = sag(u) + 6;
        f.line(x + u, sag(u), a, b, RED_2);
        f.rect(a - 2, b - 4, 5, 10, RED_3);
        f.rect(a - 4, b - 2, 9, 6, ORANGE_2);
        f.rect(a - 3, b - 3, 7, 8, ORANGE_3 | GLOW);
        f.rect(a - 2, b - 2, 5, 6, GOLD_1 | GLOW);
        f.rect(a - 1, b - 2, 3, 5, GOLD_2 | GLOW);
        f.lamp(a, b, 18, 190);
    }
}

fn torch(f: &mut Frame, x: i32, y: i32, t: f32) {
    f.rect(x - 3, y - 17, 7, 17, INDIGO_3);
    f.rect(x - 1, y - 15, 4, 15, VIOLET_14);
    f.rect(x - 4, y - 4, 9, 4, VIOLET_8);
    f.rect(x - 4, y - 4, 9, 1, VIOLET_18);
    f.rect(x - 6, y - 19, 13, 3, VIOLET_5);
    f.rect(x - 6, y - 19, 13, 1, VIOLET_19);
    for k in 0..12 {
        let r = ((12 - k) * 5 / 12).min(k + 2);
        let u = (ease::wave(t - k as f32 * 0.04, 0.61) * k as f32 * 0.22) as i32;
        f.rect(x + u - r, y - 20 - k, 2 * r + 1, 1, ORANGE_2 | GLOW);
        if r > 0 {
            f.rect(x + u - r + 1, y - 20 - k, 2 * r - 1, 1, GOLD_1 | GLOW);
        }
        if k < 6 {
            f.rect(x + u - 1, y - 20 - k, 3, 1, GOLD_3 | GLOW);
        }
    }
    let p = (t * 1.6).fract();
    f.set(x + 2, y - 31 - (p * 7.) as i32, GOLD_1 | GLOW);
    f.lamp(x, y - 24, 28, (219. + ease::wave(t, 0.49) * 34.) as u8);
}

fn banner(f: &mut Frame, x: i32, y: i32, d: i32, side: usize, t: f32) {
    let colors = TEAM[side];
    f.line(x, y, x + 19 * d, y + 1, WOOD_4);
    for i in 1..=16 {
        let u = x + i * d;
        let v = y + (ease::wave(t - i as f32 * 0.04, 2.7) * 1.6).round() as i32;
        let h = 25 - (i - 8_i32).abs() / 3;
        f.rect(
            u,
            v,
            1,
            h,
            if i < 3 {
                colors[0]
            } else if i < 6 {
                colors[1]
            } else {
                colors[2]
            },
        );
        f.rect(u, v, 1, 1, GOLD_2);
        f.rect(u, v + h - 2, 1, 1, GOLD_2);
        if i == 16 {
            f.rect(u, v + 1, 1, h - 2, colors[3]);
        }
    }
}

pub(super) fn pennant(f: &mut Frame, x: i32, y: i32, d: i32, side: usize, t: f32) {
    for i in 0..27 {
        let u = x + i * d;
        let v = y + (ease::wave(t - i as f32 * 0.035, 0.93) * 2.1).round() as i32 + i / 8;
        let h = 11 - (i - 17).max(0);
        f.rect(u, v, 1, h, TEAM[side][if i < 4 { 1 } else { 2 }] | GLOW);
        f.set(u, v, TEAM[side][3] | GLOW);
        f.set(u, v + h - 1, TEAM[side][0]);
    }
}
