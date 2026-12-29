//! Landmarks and their miniature inhabitants.

use super::{Map, Point};
use crate::{
    art::chart::*,
    folk::{Act, Person, person_small},
};
use atoll_tide::{
    Frame, GLOW, How, Ink, Sprite,
    ease::{out_back, smooth, wave},
    ink::*,
};
use std::f32::consts::FRAC_PI_2;

const LAND: [&Sprite; 6] = [&GATE, &ARENA, &TOWN, &TOWER, &FARM, &PORT];
const SMALL: [&Sprite; 6] = [
    &GATE_SMALL,
    &ARENA_SMALL,
    &TOWN_SMALL,
    &TOWER_SMALL,
    &FARM_SMALL,
    &PORT_SMALL,
];

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, focus: &[f32; 9]) {
    for (i, sprite) in (if map.small { SMALL } else { LAND })
        .into_iter()
        .enumerate()
    {
        let (x, y) = map.island(i);
        let bottom = y + sprite.h() / 2;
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
                    (v as f32 * 0.72).round() as i32
                } else {
                    v
                }
            };
            (x + d(dx), y - lift + d(dy))
        };
        let light = match i {
            0 => {
                let (gx, gy) = local(0, -12);
                f.lamp(gx, gy, 20, (120.0 + wave(t, 3.6) * 55.0) as u8);
                for k in 0..4 {
                    let p = (t / 2.2 + k as f32 * 0.25).fract();
                    let a = gx + (wave(p, 1.0) * 4.0) as i32;
                    f.set(a, gy + 4 - (p * 12.0) as i32, WHITE_3 | GLOW);
                }
                local(0, 3)
            }
            1 => {
                for (dx, dy, color) in [(0, -32, RED_7), (-20, -20, BLUE_18), (18, -20, SKY_9)] {
                    flag(f, local(dx, dy), color, t + dx as f32 * 0.13, map.small);
                }
                let stride = (wave(t, 5.2) * 6.0) as i32;
                person(f, local(stride - 6, 3), RED_7, t, 1);
                person(f, local(stride + 6, 3), BLUE_18, t + 0.3, -1);
                let (bx, by) = local(stride + (wave(t, 1.9) * 3.0) as i32, 3);
                f.disc(
                    bx,
                    by - (wave(t, 0.95).abs() * 4.0) as i32,
                    1,
                    GOLD_3 | GLOW,
                );
                local(0, 18)
            }
            2 => {
                smoke(f, local(8, -25), t);
                local(8, -5)
            }
            3 => {
                let (lx, ly) = local(5, -18);
                f.beam(lx, ly, t * 0.71, 0.15, 75, 235);
                f.lamp(lx, ly, 25, 182);
                f.disc(lx, ly, 2, GOLD_3 | GLOW);
                local(6, 8)
            }
            4 => {
                mill(f, local(9, -12), if map.small { 11 } else { 15 }, t);
                local(9, 0)
            }
            _ => {
                let (rx, ry) = local(8, 10);
                f.draw(
                    &RESCUE,
                    rx + (2.0 * wave(t, 4.1)).round() as i32,
                    ry + wave(t, 2.6).round() as i32,
                );
                f.rect(rx - 4, ry + 2, 8, 1, SKY_9);
                local(-3, -13)
            }
        };
        if glow > 0.0 {
            let (lx, ly) = light;
            f.lamp(lx, ly, 39, (glow * 250.0) as u8);
            if glow > 0.25 {
                f.rect(lx - 1, ly - 2, 3, 3, GOLD_1 | GLOW);
                f.set(lx, ly - 1, WHITE_2 | GLOW);
                let walk = (10.0 * glow) as i32;
                for dir in [-1, 1] {
                    let feet = local(dir * (walk - 2), if i == 5 { -5 } else { 12 });
                    let action = if glow < 0.94 {
                        Act::Walk
                    } else {
                        match (i, dir) {
                            (2, 1) => Act::Hammer,
                            (5, 1) => Act::Fish,
                            (1, _) => Act::Cheer,
                            (_, 1) => Act::Wave,
                            _ => Act::Point,
                        }
                    };
                    let visitor = Person::nth((i as u32 + u32::from(dir > 0) * 3) % 7);
                    person_small(f, &visitor, action, t, feet.0, feet.1, dir < 0);
                }
            }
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

fn mill(f: &mut Frame, (x, y): Point, r: i32, t: f32) {
    for arm in 0..4 {
        let (s, c) = (arm as f32 * FRAC_PI_2 + t * 0.58 + 0.4).sin_cos();
        let p = |d: i32, a: i32| {
            (
                x + (c * d as f32 - s * a as f32).round() as i32,
                y + (s * d as f32 + c * a as f32).round() as i32,
            )
        };
        let (u, v) = p(r, 0);
        f.line(x, y, u, v, WOOD_1);
        for d in 4..=r {
            let (a, b) = p(d, 1);
            let (u, v) = p(d, if r > 12 { 4 } else { 3 });
            f.line(a + 1, b + 1, u + 1, v + 1, WOOD_3);
            f.line(a, b, u, v, if d % 5 == 0 { WOOD_8 } else { WHITE_2 });
        }
    }
    f.disc(x, y, 2, RED_1);
    f.disc(x, y, 1, GOLD_1);
}

fn smoke(f: &mut Frame, (x, y): Point, t: f32) {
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

fn person(f: &mut Frame, (x, y): Point, color: Ink, t: f32, dir: i32) {
    let hop = i32::from(wave(t, 0.52) > 0.44);
    f.rect(x - 2, y, 5, 1, VIOLET_6);
    let y = y - hop;
    f.rect(x - 1, y - 2, 3, 2, color);
    f.rect(x - 1, y - 5, 3, 3, WOOD_6);
    f.rect(x - 2, y - 6, 4, 2, PINK_1);
    f.set(x + dir, y - 4, BLUE_1);
    f.set(x + dir * 2, y - 2 - hop, WOOD_8);
}
