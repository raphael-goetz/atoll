//! The blank survey squares on the eastern fold keep the pencilled plans
//! hidden. A lantern exposes whole squares and leaves a fading trail.

use super::{Map, Point};
use crate::{Input, art::chart::*};
use atoll_tide::{
    Frame, GLOW, Ink, Sprite,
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
        self.trail.iter().fold(-100, |best, &((px, py), strength)| {
            if strength == 0.0 {
                return best;
            }
            best.max((39.0 * strength) as i32 - (x - px).abs().max((y - py).abs()))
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

const PLANS: [&Sprite; 3] = [&SEALED, &COFFEE, &BRIDGE];

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, at: f32, lamp: &Lantern, focus: &[f32; 9]) {
    let a = map.area;
    let size = if map.small { 4 } else { 6 };
    let retreat = (smooth(span(at, 0.68, 0.96)) * a.w as f32 * 0.04) as i32;
    let left = a.x + map.offset.0 + a.w * 4 / 5 + retreat;
    let dyes: [Ink; 256] = std::array::from_fn(|i| tint(i as Ink, at));
    let sites = [6, 7, 8].map(|i| map.island(i));
    let pointer = lamp.trail.iter().any(|e| e.1 > 0.0);
    let far = focus[6..].iter().copied().fold(0.0_f32, f32::max);
    let margin = (smooth(far) * 50.0) as i32;
    let selected = focus[6..].iter().position(|&n| n == far && far > 0.0);
    for y in (0..f.h()).step_by(size as usize) {
        let v = (y - map.area.y - map.offset.1 / 4 + 29 + (wave(t, 12.7) * 5.0) as i32)
            .rem_euclid(MIST.h() * 2);
        let v = v.min(MIST.h() * 2 - 1 - v);
        let src = &MIST.pixels()[(v * MIST.w()) as usize..][..MIST.w() as usize];
        let first = src.iter().position(|&c| c != 0).unwrap_or(src.len()) as i32;
        let drift = (wave(t + y as f32 * 0.09, 9.0) * 3.0) as i32;
        let start = left - margin + (first - 30) * a.w / 470 + drift;
        let start = start.div_euclid(size) * size;
        f.rect(start - 3, y, 3, size, BLUE_5);
        let i = selected.unwrap_or_else(|| {
            sites
                .iter()
                .position(|&(_, sy)| y < sy + a.h / 6)
                .unwrap_or(2)
        });
        let (cx, cy) = sites[i];
        let sprite = PLANS[i];
        let radius = (smooth(focus[i + 6]) * 49.0) as i32;
        for x in (start.max(0)..f.w()).step_by(size as usize) {
            let u = (first + x - start).clamp(0, MIST.w() - 1);
            let ink = dyes[src[u as usize] as usize];
            let paper = if ink == 0 { VIOLET_17 } else { ink };
            let grain = ((x / size * 61 + y / size * 31).rem_euclid(13) - 6) / 2;
            let cast = if pointer {
                lamp.opening(x + size / 2, y + size / 2)
            } else {
                -100
            };
            let d = (x + size / 2 - cx).abs().max((y + size / 2 - cy).abs() + 6);
            let light = cast.max(if radius > 0 { radius - d } else { -100 }) + grain;
            if light >= 0 {
                let blue = match light {
                    0..=3 => VIOLET_14,
                    4..=8 => INDIGO_11,
                    9..=14 => INDIGO_7,
                    _ => INDIGO_3,
                };
                f.rect(x, y, size, size, blue);
                f.rect(x, y, size, 1, if light > 10 { INDIGO_5 } else { VIOLET_17 });
                for j in 0..size {
                    for k in 0..size {
                        let c =
                            sprite.get(x + k - cx + sprite.w() / 2, y + j - cy + sprite.h() / 2);
                        if c != 0 {
                            f.set(x + k, y + j, c);
                        }
                    }
                }
            } else {
                let shadow = match paper {
                    WOOD_8 | PINK_11 | PINK_10 => VIOLET_18,
                    VIOLET_18 => VIOLET_17,
                    VIOLET_17 => INDIGO_14,
                    _ => VIOLET_14,
                };
                f.rect(
                    x,
                    y,
                    size,
                    size,
                    if light >= -5 { WOOD_8 | GLOW } else { paper },
                );
                if grain > 0 || light >= -5 {
                    f.rect(x, y + size - 1, size, 1, shadow);
                    f.rect(x + size - 1, y, 1, size, shadow);
                }
            }
        }
    }
    for (i, (cx, cy)) in sites.into_iter().enumerate() {
        let glow = focus[i + 6];
        if glow > 0.0 {
            f.lamp(cx + 14, cy - 5, 56, (glow * 175.0) as u8);
            let ly = cy - 25 + wave(t, 3.8).round() as i32;
            f.lamp(cx + 36, ly, 31, (glow * 240.0) as u8);
            if glow > 0.5 {
                f.draw(&LANTERN, cx + 36, ly + 5);
            }
        } else if far == 0.0 && lamp.opening(cx, cy) < -12 {
            mark(f, cx, cy, i);
        }
    }
    if let (p, 1.0) = lamp.trail[0] {
        f.lamp(p.0, p.1, 38, 235);
        f.draw(&LANTERN, p.0 + 5, p.1 + 11);
    }
}

fn mark(f: &mut Frame, x: i32, y: i32, i: usize) {
    // Miniature drafting marks on the unopened paper.
    let rows = match i {
        0 => [
            "  ###  ", " #   # ", "#######", "## # ##", "## # ##", "#######",
        ],
        1 => [
            "    ## ", " ###   ", "#   #  ", " ###   ", "# # #  ", "#####  ",
        ],
        _ => [
            " #     ", " ##    ", " # #   ", "###### ", " #  #  ", " #     ",
        ],
    };
    for (j, line) in rows.iter().enumerate() {
        for (k, c) in line.bytes().enumerate() {
            if c == b'#' {
                f.rect(x - 7 + k as i32 * 2, y - 6 + j as i32 * 2, 2, 2, INDIGO_11);
            }
        }
    }
}
