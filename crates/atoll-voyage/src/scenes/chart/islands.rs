//! Landmarks and their miniature inhabitants.

use super::{Map, Point};
use crate::{
    art::chart::*,
    folk::{self, Act, Person},
};
use atoll_tide::{
    Frame, GLOW, How, Ink, Sprite,
    ease::{out_back, smooth, wave},
    ink::*,
};

const LAND: [&Sprite; 6] = [&GATE, &ARENA, &TOWN, &TOWER, &FARM, &PORT];
const SMALL: [&Sprite; 6] = [
    &GATE_SMALL,
    &ARENA_SMALL,
    &TOWN_SMALL,
    &TOWER_SMALL,
    &FARM_SMALL,
    &PORT_SMALL,
];

const MINI: [&Sprite; 6] = [
    &GATE_MINI,
    &ARENA_MINI,
    &TOWN_MINI,
    &TOWER_MINI,
    &FARM_MINI,
    &PORT_MINI,
];

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, focus: &[f32; 9]) {
    let ambient = 1.0 - super::model::light(focus);
    for (i, sprite) in (if map.mini {
        MINI
    } else if map.small {
        SMALL
    } else {
        LAND
    })
    .into_iter()
    .enumerate()
    {
        if focus[i] > 0.48 {
            continue;
        }
        let (x, y) = map.island(i);
        let bottom = y + sprite.h() / 2 - 1;
        let lift = (out_back(focus[i]) * 9.0).round() as i32;
        let glow = smooth(focus[i]);
        if x < -45 || x > f.w() + 45 || y < -45 || y > f.h() + 55 {
            continue;
        }
        f.draw_with(
            sprite,
            x - 2,
            bottom + 3,
            &How {
                solid: Some(BLUE_5),
                ..How::default()
            },
        );
        let anchor = bottom - lift;
        shore(f, sprite, x, anchor, t, glow);
        let local = |dx: i32, dy: i32| {
            let d = |v| {
                if map.small {
                    (v as f32 * if map.mini { 0.39 } else { 0.63 }).round() as i32
                } else {
                    v
                }
            };
            (x + d(dx), y - lift + d(dy))
        };
        match i {
            0 => {
                let (gx, gy) = local(0, -10);
                f.lamp(gx, gy, 20, (ambient * (120.0 + wave(t, 3.6) * 55.0)) as u8);
                for k in 0..if map.mini { 1 } else { 4 } {
                    let p = (t / 2.2 + k as f32 * 0.25).fract();
                    let a = gx + (wave(p, 1.0) * if map.mini { 1.0 } else { 4.0 }) as i32;
                    f.set(a, gy + 4 - (p * 12.0) as i32, WHITE_3 | GLOW);
                }
            }
            1 => {
                for (dx, color) in [(-22, RED_7), (22, SKY_8)] {
                    if dx < 0 && !map.small {
                        continue;
                    }
                    let (u, v) = local(if map.mini { dx * 3 / 4 } else { dx }, -22);
                    f.rect(u, v - 5, 1, 6, WOOD_1);
                    flag(f, (u, v - 5), color, t + dx as f32 * 0.13, map.small);
                }
                if map.mini {
                    continue;
                }
                let stride = (wave(t, 4.7) * 4.0) as i32;
                for dir in [-1, 1] {
                    let visitor = Person::team(u32::from(dir > 0), dir < 0);
                    let (px, py) = local(stride + dir * 10, 4);
                    f.rect(px - 3, py, 6, 1, LEAF_3);
                    folk::person_small(
                        f,
                        &visitor,
                        Act::Run,
                        t + dir as f32 * 0.29,
                        px,
                        py,
                        dir > 0,
                    );
                }
                let p = ((t / 0.92).rem_euclid(2.0) - 1.0).abs();
                let (bx, by) = local(stride + (12.0 * p).round() as i32 - 6, 3);
                f.rect(
                    bx - 1,
                    by - 2 - (19.0 * p * (1.0 - p)).round() as i32,
                    2,
                    2,
                    GOLD_3 | GLOW,
                );
            }
            2 => {
                if !map.mini {
                    smoke(f, local(6, -26), t);
                }
            }
            3 => {
                let (lx, ly) = local(6, if map.mini { -13 } else { -20 });
                f.beam(lx, ly, t * 0.71, 0.15, 75, (235.0 * ambient) as u8);
                f.lamp(lx, ly, 25, (182.0 * ambient) as u8);
                f.rect(lx - 1, ly - 1, 2, 2, GOLD_3 | GLOW);
            }
            4 => {
                rotor(
                    f,
                    local(10, if map.mini { -10 } else { -14 }),
                    if map.mini {
                        6
                    } else if map.small {
                        9
                    } else {
                        13
                    },
                    t,
                );
            }
            _ => {
                let (rx, ry) = local(4, 10);
                if map.mini {
                    f.rect(rx - 3, ry - 3, 7, 3, RED_7);
                    f.rect(rx - 1, ry - 5, 3, 2, WHITE_2);
                    continue;
                }
                f.draw(
                    &RESCUE,
                    rx + (2.0 * wave(t, 4.1)).round() as i32,
                    ry + wave(t, 2.6).round() as i32,
                );
                f.rect(rx - 4, ry + 2, 8, 1, SKY_9);
            }
        };
        if !map.small {
            let at = [
                (-23, -19),
                (-24, -21),
                (-15, -19),
                (-20, -17),
                (-21, -18),
                (-21, -18),
            ][i];
            banner(f, local(at.0, at.1), i, t);
        }
        if glow > 0.0 {
            f.lamp(x, y, 36, (220.0 * glow) as u8);
        }
    }
}

fn shore(f: &mut Frame, sprite: &Sprite, x: i32, y: i32, t: f32, glow: f32) {
    let (left, top) = (x - sprite.w() / 2, y + 1 - sprite.h());
    let phase = (t * 7.0) as i32;
    for (v, row) in sprite
        .pixels()
        .chunks_exact(sprite.w() as usize)
        .enumerate()
    {
        for (u, &c) in row.iter().enumerate() {
            if c == 0 {
                continue;
            }
            let (u, v) = (u as i32, v as i32);
            let (px, py) = (left + u, top + v);
            let mut ink = c;
            if matches!(c, SKY_7 | SKY_10) {
                let tide = (u + v * 2 + phase).rem_euclid(21);
                ink = match tide {
                    0..=2 if glow > 0.4 => GOLD_3 | GLOW,
                    0..=2 => SKY_10,
                    3..=8 => SKY_9,
                    _ => SKY_7,
                };
                if tide <= 5 && sprite.get(u, v + 1) == 0 {
                    f.set(px - 1, py + 2, SKY_5);
                    f.set(px, py + 2, SKY_7);
                }
            }
            f.set(px, py, ink);
        }
    }
}

fn flag(f: &mut Frame, (x, y): Point, ink: Ink, t: f32, small: bool) {
    let n = if small { 6 } else { 9 };
    for i in 1..n {
        let dy = wave(t - i as f32 * 0.058, 1.59).round() as i32;
        let h = (n - i + 2) / 3;
        f.rect(x + i, y + dy, 1, h + 1, ink);
        if i < 4 {
            f.set(x + i, y + dy, if ink == RED_7 { RED_8 } else { SKY_9 });
        }
    }
}

pub(super) fn rotor(f: &mut Frame, (x, y): Point, r: i32, t: f32) {
    // Read each destination pixel once in the rotor's local grid. Drawing
    // adjacent moving ribs in order lets the next rib's shadow eat the sail.
    let (s, c) = (t * 0.58 + 0.4).sin_cos();
    let width = (r / 3).clamp(2, 6);
    let extent = r + 1;
    for dy in -extent..=extent {
        for dx in -extent..=extent {
            let u = (dx as f32 * c + dy as f32 * s).round() as i32;
            let v = (dy as f32 * c - dx as f32 * s).round() as i32;
            // Fold the four identical arms onto the positive horizontal axis.
            let (d, a) = if u.abs() >= v.abs() {
                (u.abs(), v * u.signum())
            } else {
                (v.abs(), -u * v.signum())
            };
            if d > r || a < 0 || a > width {
                continue;
            }
            let ink = if a == 0 {
                WOOD_1
            } else if d < (r / 3).max(3) {
                continue;
            } else if a == width || d == r {
                WOOD_3
            } else if r >= 13 && d == r - 2 {
                RED_6
            } else if d % 5 == 0 || a == 1 && width > 3 {
                WOOD_8
            } else {
                WHITE_2
            };
            f.set(x + dx, y + dy, ink);
        }
    }
    let h = if r > 15 { 3 } else { 2 };
    f.rect(x - h, y - h, h * 2 + 1, h * 2 + 1, RED_1);
    f.rect(x - h + 1, y - h + 1, h * 2 - 1, h * 2 - 1, ORANGE_3);
    f.rect(x - 1, y - 1, 2, 2, GOLD_3);
}

pub(super) fn smoke(f: &mut Frame, (x, y): Point, t: f32) {
    for k in 0..3 {
        let p = (t / 2.9 + k as f32 / 3.0).fract();
        if p < 0.86 {
            f.disc(
                x + (p * p * 12.0) as i32,
                y - 2 - (p * 12.0) as i32,
                if p < 0.62 { 1 } else { 0 },
                if p < 0.3 { WOOD_6 } else { SKY_7 },
            );
        }
    }
}

/// A pictogram on the cloth identifies each landmark without a text label.
pub(super) fn banner(f: &mut Frame, (x, y): Point, i: usize, t: f32) {
    const SIGNS: [[u8; 5]; 6] = [
        [14, 17, 17, 17, 17],
        [17, 10, 4, 10, 17],
        [15, 14, 4, 4, 4],
        [4, 21, 14, 4, 14],
        [4, 21, 14, 4, 4],
        [14, 17, 17, 17, 14],
    ];
    let cloth = [BLUE_15, RED_5, ORANGE_2, BLUE_13, LEAF_4, RED_4][i];
    f.rect(x, y - 10, 2, 15, WOOD_1);
    f.rect(x + 1, y - 10, 1, 13, WOOD_5);
    f.rect(x, y - 12, 2, 2, GOLD_2 | GLOW);
    for j in 0..10 {
        let v = y - 9 + i32::from(wave(t - j as f32 * 0.058, 1.85) > 0.35);
        f.rect(x + 2 + j, v, 1, 8, cloth);
        f.set(x + 2 + j, v + 7, INDIGO_7);
        if (2..7).contains(&j) {
            for (k, bits) in SIGNS[i].iter().enumerate() {
                if bits & (1 << (j - 2)) != 0 {
                    f.set(x + 2 + j, v + 1 + k as i32, WHITE_2 | GLOW);
                }
            }
        }
    }
}
