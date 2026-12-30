//! Two fixed islands frame the 18 moving blocks of the arena.

use crate::{
    art::arena::{STAND_BLUE, STAND_RED},
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, GLOW, How, Ink, ease, ink::*};

use super::{
    Arena,
    bot::team,
    stage::{Game, HILL},
    view::View,
};

pub(super) const TEAM: [[Ink; 4]; 2] = [
    [RED_2, RED_5, RED_7, RED_8],
    [BLUE_8, BLUE_12, BLUE_15, BLUE_18],
];

const ROCK: [[&str; 4]; 2] = [
    ["ggggmmm", " Vddmc ", "  VcsV ", "   xV  "],
    ["mmmgggg", " cmddV ", " VscV  ", "  Vx   "],
];
const KEEP: [&str; 4] = ["v v", "vov", "bEb", "vDv"];
const RING_ROCK: [[&str; 4]; 2] = [
    ["gggg   ", " Vdm   ", "  cV   ", "  x    "],
    ["   gggg", "   mdV ", "   Vc  ", "    x  "],
];

pub(super) fn stage(f: &mut Frame, v: &View, arena: &Arena) {
    for side in 0..2 {
        stand(f, v, arena, side);
    }
    let m = &arena.play;
    super::stones::draw(f, v, arena);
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
            if m.bots.iter().any(|b| b.pause > 23 && b.y == 32.) {
                blocks::build(f, &["___"], v.x(-144.), v.y(16.), 16, &Look::default());
            }
            for (i, step) in super::stage::COURSE[1..4].iter().enumerate() {
                let x = v.x(step.left + 4.);
                let y = v.y(step.height);
                let landed = m.bots.iter().any(|b| b.checkpoint == i + 1 && b.squash > 0);
                f.rect(x, y - 14, 1, 14, WOOD_3);
                f.rect(x + 1, y - 14, 7, 5, GOLD_1 | GLOW);
                f.rect(x + 1, y - 14, 5, 1, WHITE_2 | GLOW);
                f.set(x + 7, y - 12, INDIGO_9);
                if landed {
                    f.rect(x - 4, y, (step.right - step.left) as i32, 1, GOLD_2 | GLOW);
                    f.lamp(x, y - 8, 20, 176);
                    super::stones::spark(f, x + 5, y - 17, 2);
                }
            }
            super::signage::bell(f, v.x(126.), v.y(64.), m);
        }
    }
}

fn ring(f: &mut Frame, v: &View, radius: f32) {
    let edge = radius.round() as i32;
    let center = v.x(0.);
    for sign in [-1, 1] {
        let x = center + sign * edge;
        let left = |inset: i32, width: i32| {
            if sign > 0 {
                x - inset - width
            } else {
                x + inset
            }
        };
        for (inset, width, depth) in [(0, 4, 4), (4, 8, 8), (12, edge - 12, 12)] {
            let u = left(inset, width);
            f.rect(u, v.floor - depth - 2, width, 2, BLUE_18 | GLOW);
            f.rect(u, v.floor + depth, width, 2, TEAL_3 | GLOW);
            f.rect(u, v.floor + depth, width, 1, WHITE_3 | GLOW);
            if inset > 0 {
                let corner = left(inset, 2);
                f.rect(corner, v.floor - depth, 2, 4, BLUE_18 | GLOW);
                f.rect(corner, v.floor + depth - 4, 2, 4, TEAL_3 | GLOW);
            }
        }
        // The current circulates round the perimeter, still visible when
        // the two active edges lie just outside a narrow frame.
        let span = edge - 12;
        let step = (v.clock * 56.) as i32;
        for i in (0..span).step_by(32) {
            let dash = (step + i) % span;
            let w = 5.min(span - dash);
            f.rect(left(12 + dash, w), v.floor - 14, w, 1, SKY_10 | GLOW);
            f.rect(left(edge - dash - w, w), v.floor + 12, w, 1, TEAL_3 | GLOW);
        }
        f.lamp(x, v.floor, 25, 235);
        f.rect(x - 1, v.floor - 6, 3, 13, SKY_10 | GLOW);
        for i in 0..7 {
            let p = (v.clock * 0.9 + i as f32 * 0.13).fract();
            let u = (ease::wave(p + i as f32, 0.8) * 4.) as i32;
            f.rect(x + u, v.floor - (p * 31.) as i32, 2, 2, TEAL_3 | GLOW);
        }
    }
}

fn stand(f: &mut Frame, v: &View, arena: &Arena, side: usize) {
    let d = if side == 0 { -1 } else { 1 };
    let x = v.x(120. * d as f32);
    if (side == 0 && x + 24 <= 4) || (side == 1 && x - 24 >= f.w() - 4) {
        return;
    }
    let y = v.floor;
    let clock = v.clock + side as f32 * 0.37;
    let look = Look {
        time: clock,
        ..Look::default()
    };
    let left = if side == 0 { v.x(-208.) } else { v.x(96.) };
    let base = if arena.play.game == Game::Ring {
        &RING_ROCK[side]
    } else {
        &ROCK[side]
    };
    blocks::build(
        f,
        base,
        left,
        y + 64,
        16,
        &Look {
            swap: Some(&super::stones::MOONLIT),
            ..look
        },
    );
    blocks::cast(f, base, left, y + 64, 16);
    let finishing = arena.play.game == Game::Parkour && side == 1;
    let tower = if finishing { &KEEP[1..] } else { &KEEP[..] };
    blocks::build(f, tower, x - 24, y, 16, &look);
    blocks::cast(f, tower, x - 24, y, 16);
    // Warm light leaking through the open gate and across its stone sill.
    f.rect(x - 5, y - 19, 10, 19, ORANGE_2);
    f.rect(x - 4, y - 18, 8, 18, GOLD_1 | GLOW);
    f.rect(x - 3, y - 17, 5, 17, GOLD_2 | GLOW);
    f.rect(x - 3, y - 17, 1, 17, GOLD_3 | GLOW);
    f.rect(x - 6, y - 1, 12, 1, WOOD_8 | GLOW);
    f.lamp(x, y - 8, 20, 180);
    let carrier = arena
        .play
        .bots
        .iter()
        .enumerate()
        .any(|(id, b)| b.flag && team(id) != side);
    if !finishing {
        standard(
            f,
            x,
            y,
            side,
            d,
            arena.play.game == Game::Capture && !carrier,
            clock,
        );
    }
    torch(f, x - d * 16, y, clock);
    let bleacher = v.x(168. * d as f32);
    festoon(f, bleacher, y, clock);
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
    f.draw_with(
        strip.at(index),
        bleacher,
        y - 1,
        &How {
            flip: d > 0,
            ..How::default()
        },
    );
    for n in 0..3 {
        let p = (clock / (5.5 + n as f32 * 0.6) + n as f32 * 0.23).fract();
        let x = x + (n * 24 + (ease::wave(clock + n as f32, 2.4) * 4.) as i32) * d;
        let leaf_y = y + 32 + (p * p * 56.) as i32;
        f.rect(x, leaf_y, 2, 2, LEAF_4);
        f.set(x + 1, leaf_y, LEAF_7);
    }
}

fn festoon(f: &mut Frame, x: i32, y: i32, t: f32) {
    for post in [x - 23, x + 23] {
        f.rect(post - 1, y - 69, 3, 69, PINK_1);
        f.rect(post, y - 68, 1, 68, WOOD_3);
        f.rect(post - 2, y - 72, 5, 5, RED_2);
        f.rect(post - 1, y - 72, 3, 2, GOLD_1);
    }
    for i in -3_i32..=3 {
        let top = y - 62 - i.abs() * 2;
        f.rect(x + i * 7 - 3, top, 7, 2, PINK_1);
        f.rect(x + i * 7 - 3, top, 7, 1, WOOD_3);
    }
    if let Some(lamp) = blocks::tile('n', 16) {
        for u in [-16, 0, 16] {
            let sway = (ease::wave(t + u as f32 * 0.021, 3.8) * 2.).round() as i32;
            let a = x + u + sway;
            let b = y - 62 - u.abs() / 4;
            f.draw(lamp, a, b + 15);
            f.lamp(a, b + 9, 20, 200);
        }
    }
}

fn torch(f: &mut Frame, x: i32, y: i32, t: f32) {
    if let Some(torch) = blocks::tile('t', 16) {
        f.draw(torch, x, y - 1);
        let rise = (t * 1.6).fract();
        let offset = (ease::wave(t, 0.7) * 2.) as i32;
        f.rect(x + offset, y - 15 - (rise * 6.) as i32, 2, 2, GOLD_2 | GLOW);
        f.lamp(x, y - 12, 26, (221. + ease::wave(t, 0.49) * 31.) as u8);
    }
}

fn standard(f: &mut Frame, x: i32, y: i32, side: usize, d: i32, flying: bool, t: f32) {
    let pole = x + d * 8;
    let tip = (y - 96).max(3).min(y - 86);
    f.rect(pole - 1, tip + 2, 3, y - tip - 50, PINK_1);
    f.rect(pole, tip + 2, 1, y - tip - 50, WOOD_4);
    f.rect(pole - 2, tip, 5, 5, GOLD_1 | GLOW);
    f.rect(pole - 2, tip, 3, 3, GOLD_3 | GLOW);
    if flying {
        pennant(f, pole, tip + 6, d, side, t);
    }
    let left = x - 8;
    f.rect(left - 2, y - 82, 20, 2, WOOD_2);
    f.rect(left - 2, y - 82, 20, 1, GOLD_2 | GLOW);
    if let Some(cloth) = blocks::tile(if side == 0 { 'R' } else { 'U' }, 16) {
        f.draw(cloth, x, y - 65);
        f.draw(cloth, x, y - 53);
    }
    f.rect(left + 3, y - 59, 10, 2, GOLD_2 | GLOW);
    f.rect(x - 1, y - 61, 2, 6, GOLD_3 | GLOW);
}

pub(super) fn pennant(f: &mut Frame, x: i32, y: i32, d: i32, side: usize, t: f32) {
    for i in 0..6 {
        let u = x + i * d * 4 - if d < 0 { 4 } else { 0 };
        let v = y + (ease::wave(t - i as f32 * 0.11, 0.93) * 2.).round() as i32 + i / 3;
        let h = if i == 5 { 8 } else { 12 };
        f.rect(u, v, 4, h, TEAM[side][if i == 0 { 1 } else { 2 }] | GLOW);
        f.rect(u, v, 4, 1, TEAM[side][3] | GLOW);
        f.rect(u, v + h - 1, 4, 1, TEAM[side][0]);
    }
}
