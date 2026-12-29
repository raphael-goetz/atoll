//! Distant block settlements linked by light travelling across the water.
use std::f32::consts::TAU;

use super::{View, actor::IGNITION, mix, ramp};
use crate::world::{blocks, fx, sea, sky};
use atoll_tide::{
    Frame, GLOW, Rect, Rng,
    ease::{span, wave},
    ink::*,
};

const FORT: &[&str] = &[
    "   R   U",
    "  uuu uuu",
    "L wow wow L",
    "L wbbbwbw L",
    "l wwwowww l",
    "ggggggggggg",
    " sbbbsbbbs",
];
const BEACON: &[&str] = &["   u", "  uou", "   w  L", "   u  l", "gggggggg", " sbbbbb"];
const ARCH: &[&str] = &["  qqq", "L qPq L", "l qPq l", "ggggggg", " bbbbb"];
const DORMANT: &[&str] = &["  qqq", "L q q L", "l q q l", "ggggggg", " bbbbb"];
const COTTAGE: &[&str] = &[" L  r", "LL rrr", " l wow n", "ggggggpp", "  bbbs"];
const MILL: &[&str] = &["  r", " rrr  L", " wow LL", "ggggggg", " bbbbs"];
const PIER: &[&str] = &["  L", " LL f", "  l n", " gggppp", "  ss"];

#[derive(Clone, Copy)]
pub(super) struct Ring {
    x: i32,
    y: i32,
    pub(super) rx: i32,
    pub(super) ry: i32,
    small: bool,
    size: i32,
}

impl Ring {
    pub(super) fn layout(w: i32, h: i32, pan: f32) -> Self {
        let small = w < 320;
        let size = if w >= 355 && h >= 180 && pan > 0.67 {
            8
        } else {
            4
        };
        let rx = if small {
            (w * 32 / 100).max(32)
        } else {
            mix(w * 20 / 100, w * 37 / 100, pan)
        };
        let ry = mix((h / 9).max(14), h * 19 / 100, pan);
        let x = mix(
            if small {
                (w / 5).max(23) - rx
            } else {
                w * 25 / 100
            },
            w / 2,
            pan,
        );
        let y = mix(
            if small {
                (h * 81 / 100).max(75)
            } else {
                h * 83 / 100
            },
            h * 67 / 100,
            pan,
        );
        Self {
            x,
            y,
            rx,
            ry,
            small,
            size,
        }
    }

    fn count(&self) -> usize {
        if self.small { 4 } else { 6 }
    }
    pub(super) fn target(&self) -> (i32, i32) {
        self.node(1)
    }
    fn node(&self, i: usize) -> (i32, i32) {
        let (u, v) = if self.small {
            [(0, -8), (8, 0), (0, 8), (-8, 0)][i % 4]
        } else {
            [(0, -8), (7, -5), (7, 5), (0, 8), (-7, 5), (-7, -5)][i % 6]
        };
        (
            self.x + 4 * (u * self.rx / 32),
            self.y + 4 * (v * self.ry / 32),
        )
    }
    fn trace(&self, i: usize) -> [(i32, i32); 4] {
        let (x, y) = self.node(i);
        let (xx, yy) = self.node(i + 1);
        let mx = x + 4 * ((xx - x) / 8);
        let my = y + 4 * ((yy - y) / 8);
        if self.small && i.is_multiple_of(2) {
            [(x, y), (mx, y), (xx, y), (xx, yy)]
        } else if self.small {
            [(x, y), (x, my), (x, yy), (xx, yy)]
        } else {
            [(x, y), (mx, y), (mx, yy), (xx, yy)]
        }
    }
}

pub(super) fn draw(f: &mut Frame, v: &View, water: &sea::Sea) {
    water.draw(f, v.horizon, sky::NIGHT, v.time);
    let r = v.ring;
    lanes(f, v);
    for depth in 0..=r.count() / 2 {
        island(f, v, water, depth);
        if depth > 0 && depth < r.count() / 2 {
            island(f, v, water, r.count() - depth);
        }
    }
    if v.story >= IGNITION {
        ignite(f, v);
    }
    if v.pan > 0.3 && v.story >= 0.6 {
        rescue(f, v);
    }
    water.rings(f);
}

fn island(f: &mut Frame, v: &View, water: &sea::Sea, i: usize) {
    let r = v.ring;
    let (x, y) = r.node(i);
    let dark = i == 1 && v.story < IGNITION;
    let rows = match i {
        0 => MILL,
        1 if dark => DORMANT,
        1 => ARCH,
        2 if r.small => COTTAGE,
        2 => BEACON,
        3 if r.small => PIER,
        3 => FORT,
        4 => COTTAGE,
        _ => PIER,
    };
    let cell = if i == 3 && !r.small && r.size == 8 && f.h() < 210 {
        4
    } else {
        r.size
    };
    let width = rows.iter().map(|row| row.len()).max().unwrap_or_default() as i32 * cell;
    let left = x - (width / (cell * 2)) * cell;
    if left + width <= 0 || left >= f.w() {
        return;
    }
    let height = rows.len() as i32 * cell;
    let look = blocks::Look {
        time: v.time,
        lit: !dark,
        ..blocks::Look::default()
    };
    blocks::build(f, rows, left, y, cell, &look);
    blocks::cast_with(f, rows, left, y, cell, &look);
    water.reflect(
        f,
        Rect::new(left, y - height, width, height),
        sky::NIGHT,
        v.time,
    );
    if !dark {
        let color = if i == 1 { SKY_9 } else { GOLD_2 };
        let light = if i == 0 {
            left + cell * 2 + cell / 2
        } else if rows == PIER {
            left + cell * 4 + cell / 2
        } else {
            x + cell / 2
        };
        sea::shine(f, light, y, cell / 2, height * 3 / 4, color, v.time);
    }
}
fn lanes(f: &mut Frame, v: &View) {
    let r = v.ring;
    let join = ramp(v.story, IGNITION, IGNITION + 0.014);
    for i in 0..r.count() {
        let [a, b, c, d] = r.trace(i);
        let length = (d.0 - a.0).abs() + (d.1 - a.1).abs();
        let mut walked = 0;
        let traffic = (v.time * 0.23 + i as f32 * 0.38).rem_euclid(1.7);
        for ((x, y), (xx, yy)) in [(a, b), (b, c), (c, d)] {
            let dx = (xx - x).signum();
            let dy = (yy - y).signum();
            let len = (xx - x).abs() + (yy - y).abs();
            for step in 0..len {
                let px = x + step * dx;
                let py = y + step * dy;
                let t = walked as f32 / length as f32;
                let connected = match i {
                    0 => 1. - t <= join,
                    1 => t < join,
                    _ => true,
                };
                if py >= v.horizon && connected {
                    let pulse = (walked as f32 - v.time * 15.).rem_euclid(38.);
                    let ink = if pulse < 7. { SKY_9 } else { SKY_8 };
                    f.set(px + dy.abs(), py + dx.abs(), BLUE_13);
                    f.set(px, py, ink | GLOW);
                    if step == 0 {
                        f.rect(px - 1, py - 1, 3, 3, BLUE_18);
                        f.set(px, py, SKY_10 | GLOW);
                    }
                    if walked == mix(0, length, traffic) && (0.12..0.88).contains(&traffic) {
                        f.rect(px - 3, py - 2, 7, 2, TEAL_3 | GLOW);
                        f.rect(px - 1, py - 4, 3, 3, WHITE_3 | GLOW);
                        f.lamp(px, py, 10, 165);
                        sea::shine(f, px, py + 1, 1, 8, SKY_9, v.time);
                    }
                }
                walked += 1;
            }
        }
    }
}

fn ignite(f: &mut Frame, v: &View) {
    let (x, y) = v.ring.target();
    let age = span(v.story, IGNITION, IGNITION + 0.026);
    if age >= 1. {
        return;
    }
    f.lamp(x, y - 8, 43, mix(245, 0, age) as u8);
    fx::ring(f, x, y, 36, age, TEAL_3 | GLOW);
    let mut rng = Rng::new(781);
    for _ in 0..24 {
        let a = rng.unit() * TAU;
        let distance = (1. - (1. - age).powi(2)) * rng.range(13, 32) as f32;
        let dx = (a.sin() * distance) as i32;
        let dy = (a.cos() * distance * 0.69 + age * age * 15.) as i32;
        if rng.unit() > age * age {
            f.set(x + dx, y - 12 + dy, GOLD_3 | GLOW);
            f.set(x + dx, y - 13 + dy, ORANGE_3 | GLOW);
        }
    }
}

fn rescue(f: &mut Frame, v: &View) {
    let r = v.ring;
    let (x, y) = r.node(if r.small { 1 } else { 2 });
    let phase = (v.time / 13.7).fract();
    let cross = ramp(phase, 0.14, 0.59) - ramp(phase, 0.78, 1.);
    let dest = (x - if r.small { 18 } else { 31 }, y + 2);
    let bx = mix(r.x - r.rx / 3, dest.0, cross);
    let by = mix(r.y - 4, dest.1, cross) - mix(0, 8, (cross * std::f32::consts::PI).sin());
    let signal_y = y - if r.small { 27 } else { 6 * r.size + 7 };
    if phase < 0.58 && wave(v.time, 0.82) > -0.2 {
        f.rect(x - 3, signal_y - 3, 7, 7, RED_7 | GLOW);
        f.rect(x, signal_y - 2, 1, 3, WHITE_2);
        f.set(x, signal_y + 2, WHITE_2);
        f.lamp(x, signal_y, 13, 170);
    }
    if (0.59..0.8).contains(&phase) {
        let top = signal_y - mix(0, 11, span(phase, 0.59, 0.8));
        for (dy, width) in [5, 7, 7, 5, 3, 1].into_iter().enumerate() {
            f.rect(x - width / 2, top + dy as i32, width, 1, PINK_7 | GLOW);
        }
        f.set(x, top, INDIGO_6);
        f.set(x - 2, top + 1, WHITE_2);
        f.lamp(x, top, 11, 145);
    }
    let by = by + wave(v.time, 1.9).round() as i32;
    f.line(bx - 8, by + 1, bx + 5, by + 1, SKY_8);
    f.rect(bx - 6, by - 2, 13, 2, WOOD_2);
    f.rect(bx - 4, by, 9, 1, INDIGO_1);
    f.rect(bx + 2, by - 10, 1, 8, WOOD_1);
    f.rect(bx + 1, by - 9, 3, 4, ORANGE_3);
    f.rect(bx + 2, by - 8, 1, 2, WHITE_2 | GLOW);
    f.rect(bx - 4, by - 5, 3, 3, BLUE_12);
    f.rect(bx - 4, by - 7, 3, 2, WOOD_6);
    f.rect(bx - 4, by - 8, 4, 1, RED_5);
    f.lamp(bx + 2, by - 7, 17, 190);
    sea::shine(f, bx + 2, by + 2, 2, 19, GOLD_2, v.time);
}
