//! Two drifting banks. The last few positions of the lantern leave a
//! shrinking channel so a quick sweep reveals a trail, not a hard circle.

use super::{Map, Point};
use crate::{Input, art::chart::*};
use atoll_tide::{
    Frame, How, Ink, Sprite, bayer,
    ease::{smooth, span, wave},
    ink::*,
};

#[derive(Default)]
pub(super) struct Lantern {
    trail: [(Point, f32); 6],
    age: f32,
}

impl Lantern {
    pub(super) fn step(&mut self, input: &Input<'_>, active: bool) {
        self.age += input.dt;
        for (_, strength) in &mut self.trail {
            *strength = (*strength - input.dt * 1.65).max(0.0);
        }
        if active && let Some(p) = input.pointer {
            if self.age > 0.065 {
                self.age = 0.0;
                self.trail.rotate_right(1);
            }
            self.trail[0] = (p, 1.0);
        }
    }

    fn opening(&self, x: i32, y: i32) -> i32 {
        self.trail
            .iter()
            .fold(-10000, |best, &((px, py), strength)| {
                if strength == 0.0 {
                    return best;
                }
                let dx = x - px;
                let dy = y - py;
                best.max((1500.0 * strength * strength) as i32 - dx * dx - dy * dy)
            })
    }
}

fn tint(c: Ink, day: f32) -> Ink {
    match c {
        WOOD_8 if day < 0.32 => VIOLET_19,
        WOOD_8 if day < 0.6 => PINK_11,
        PINK_10 if day < 0.5 => VIOLET_18,
        VIOLET_14 if day < 0.32 => INDIGO_11,
        _ => c,
    }
}

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, at: f32, lamp: &Lantern, focus: &[f32; 9]) {
    let retreat = (smooth(span(at, 0.68, 0.96)) * 24.0) as i32;
    let left = map.area.right() + map.offset.0 - if map.small { 65 } else { 83 } + retreat;
    let bottom = map.area.bottom() + map.offset.1;
    let dyes: [Ink; 256] = std::array::from_fn(|i| tint(i as Ink, at));
    let colored = How {
        swap: Some(&dyes),
        ..How::default()
    };
    let edge = |y: i32| {
        left + (wave(t + y as f32 * 0.036, 8.7) * 4.0 + wave(t - y as f32 * 0.02, 5.3) * 2.0) as i32
    };
    for y in 0..f.h() {
        let start = edge(y);
        let v = (y - map.area.y - map.offset.1 / 4 + 29 + (wave(t, 12.7) * 5.0) as i32)
            .rem_euclid(MIST.h() * 2);
        let v = v.min(MIST.h() * 2 - 1 - v);
        let src = &MIST.pixels()[(v * MIST.w()) as usize..][..MIST.w() as usize];
        let first = src.iter().position(|&c| c != 0).unwrap_or(src.len()) as i32;
        f.rect(start + first - 4, y, 5, 1, BLUE_5);
        let row = f.row(y);
        for (x, pixel) in row
            .iter_mut()
            .enumerate()
            .skip((start + first).max(0) as usize)
        {
            let u = x as i32 - start;
            let col = u.min(2 * MIST.w() - 1 - u).max(0);
            let ink = src[col as usize];
            if ink != 0 {
                *pixel = dyes[ink as usize];
            }
        }
    }
    let y = bottom.max(map.area.bottom() - 9)
        + if map.small { 15 } else { 6 }
        + retreat / 2
        + (wave(t, 7.4) * 2.0) as i32;
    let x = map.area.x + 113 + map.offset.0 / 2 + (wave(t, 11.0) * 9.0) as i32;
    for j in -1..=2 {
        f.draw_with(&CURL, x + j * 221, y, &colored);
        f.draw_with(&ROLL, x + j * 221 + 68, y + 10, &colored);
    }
    f.draw_with(
        &BANK,
        left + 70,
        y - 5 + (wave(t, 8.0) * 4.0) as i32,
        &colored,
    );
    for (i, sprite) in [&SEALED, &COFFEE, &BRIDGE].into_iter().enumerate() {
        let pos = map.island(i + 6);
        plan(f, sprite, pos, t, focus[i + 6], lamp, edge(pos.1));
    }
    if let (p, 1.0) = lamp.trail[0] {
        f.lamp(p.0, p.1, 38, 235);
        f.draw(&LANTERN, p.0 + 5, p.1 + 11);
    }
}

fn plan(
    f: &mut Frame,
    sprite: &Sprite,
    (cx, cy): Point,
    t: f32,
    focus: f32,
    lamp: &Lantern,
    left: i32,
) {
    if cx > f.w() + 60 || cx < -60 || cy > f.h() + 55 || cy < -55 {
        return;
    }
    let radius = (smooth(focus) * 48.0) as i32;
    let pointer = lamp
        .trail
        .iter()
        .any(|&((x, y), strength)| strength > 0.0 && (x - cx).abs() < 94 && (y - cy).abs() < 84);
    if radius == 0 && !pointer {
        for (v, row) in sprite
            .pixels()
            .chunks_exact(sprite.w() as usize)
            .enumerate()
        {
            let y = cy + v as i32 - sprite.h() / 2;
            if !(0..f.h()).contains(&y) {
                continue;
            }
            for (u, &c) in row.iter().enumerate() {
                let x = cx + u as i32 - sprite.w() / 2;
                if c != 0
                    && !matches!(c, GOLD_2 | GOLD_3 | PINK_11 | VIOLET_19)
                    && matches!(f.get(x, y), INDIGO_14 | VIOLET_14 | VIOLET_17)
                {
                    f.set(x, y, INDIGO_11);
                }
            }
        }
        return;
    }
    let wind = |p: f32| (wave(t + p * 0.17, 5.3) * 158.0 + wave(t - p * 0.39, 4.4) * 108.0) as i32;
    let ripples: [i32; 119] = std::array::from_fn(|i| wind(i as f32));
    let shimmer = (wave(t, 5.0) * 62.0) as i32;
    for dy in -49..=49 {
        let y = cy + dy;
        if !(0..f.h()).contains(&y) {
            continue;
        }
        let curl = wind(dy as f32) + shimmer;
        for dx in -59..=59 {
            let x = cx + dx;
            if x < left.min(cx - 56) || x >= f.w() {
                continue;
            }
            let c = sprite.get(dx + sprite.w() / 2, dy + sprite.h() / 2);
            let d = dx * dx + dy * dy * 5 / 4;
            if d > 3072 {
                continue;
            }
            let clear = if radius > 0 {
                radius * radius - d
            } else {
                -10000
            };
            let cursor = if pointer { lamp.opening(x, y) } else { -10000 };
            let gap = clear.max(cursor) + curl + ripples[(dx + 59) as usize];
            if gap > -540 {
                let edge = gap + i32::from(bayer(x, y)) * 10;
                let ink = match edge {
                    100.. if c != 0 => c,
                    950.. => INDIGO_3,
                    350.. => INDIGO_5,
                    100.. => INDIGO_7,
                    -80.. => INDIGO_11,
                    -235.. => VIOLET_14,
                    -375.. => PINK_10,
                    _ => VIOLET_18,
                };
                f.set(x, y, ink);
            } else if c != 0
                && matches!(f.get(x, y), INDIGO_14 | VIOLET_14 | VIOLET_17)
                && !matches!(c, GOLD_2 | GOLD_3 | PINK_11 | VIOLET_19)
            {
                f.set(x, y, INDIGO_11);
            }
        }
    }
    if focus > 0.0 {
        f.lamp(cx + 14, cy - 5, 56, (focus * 175.0) as u8);
        let lx = cx + 36;
        let ly = cy - 25 + wave(t, 3.8).round() as i32;
        f.lamp(lx, ly, 31, (focus * 240.0) as u8);
        if focus > 0.5 {
            f.draw(&LANTERN, lx, ly + 5);
        }
    }
}
