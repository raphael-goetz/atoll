//! The little story that plays on each raised model.
use super::{Point, islands};
use crate::{
    art::chart::RESCUE,
    folk::{self, Act, Person},
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, GLOW, ease::wave, ink::*};

pub(super) fn details(f: &mut Frame, (x, y): Point, i: usize, t: f32, phase: f32, height: i32) {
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
                islands::rotor(f, (x + 6, y - 20), 14, t);
            } else {
                islands::rotor(f, (x + 6, y - 34), 20, t);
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
