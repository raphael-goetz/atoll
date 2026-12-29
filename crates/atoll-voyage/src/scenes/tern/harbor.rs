//! The approach lights, their reflections, and a launch responding to a signal.
use std::f32::consts::TAU;

use super::{View, actor::IGNITION, mix, ramp};
use crate::{
    art::tern as art,
    world::{fx, sea, sky},
};
use atoll_tide::{
    Frame, GLOW, How, Rect, Rng, Sprite,
    ease::{span, wave},
    ink::*,
};

#[derive(Clone, Copy)]
pub(super) struct Ring {
    x: i32,
    y: i32,
    pub rx: i32,
    pub ry: i32,
    small: bool,
}

impl Ring {
    pub(super) fn layout(w: i32, h: i32, tall: bool, pan: f32, dive: f32) -> Self {
        let small = tall || w < 405;
        let (start_x, start_y, rx, ry) = if tall {
            (w * 39 / 100, h * 85 / 100, w * 31 / 100, h * 8 / 100)
        } else {
            (w * 31 / 100, h * 82 / 100, w * 26 / 100, h * 9 / 100)
        };
        let x = mix(start_x, if tall { w / 2 } else { w * 64 / 100 }, pan);
        let y = mix(start_y, if tall { h * 74 / 100 } else { h * 65 / 100 }, pan);
        let rx = mix(rx, if tall { w * 38 / 100 } else { w * 29 / 100 }, pan);
        let ry = mix(ry, if tall { h * 14 / 100 } else { h * 18 / 100 }, pan);
        Self {
            x,
            // Tip the horizon up first. Even the far leg stays on the sea.
            y: y - mix(0, h + ry, dive * dive),
            rx: rx + mix(0, w / 3, dive),
            ry: ry + mix(0, h / 5, dive * dive),
            small,
        }
    }
    fn node(&self, i: usize) -> (i32, i32) {
        let (u, v) = if self.small {
            [(0, -8), (-7, -4), (-7, 4), (0, 8), (7, 4), (7, -4)][i % 6]
        } else {
            [
                (0, -8),
                (5, -6),
                (8, 0),
                (5, 6),
                (0, 8),
                (-5, 6),
                (-8, 0),
                (-5, -6),
            ][i % 8]
        };
        (
            self.x + 4 * (u * self.rx / 32),
            self.y + 4 * (v * self.ry / 32),
        )
    }

    // Both the boats and the light chase the same right-angled traces.
    fn trace(&self, i: usize) -> [(i32, i32); 4] {
        let (x, y) = self.node(i);
        let (xx, yy) = self.node(i + 1);
        let mx = x + 4 * ((xx - x) / 8);
        let my = y + 4 * ((yy - y) / 8);
        if !self.small && matches!(i, 1 | 5) {
            [(x, y), (xx, y), (xx, my), (xx, yy)]
        } else if !self.small && matches!(i, 2 | 6) {
            [(x, y), (x, my), (x, yy), (xx, yy)]
        } else if (xx - x).abs() >= (yy - y).abs() {
            [(x, y), (mx, y), (mx, yy), (xx, yy)]
        } else {
            [(x, y), (x, my), (xx, my), (xx, yy)]
        }
    }
    fn count(&self) -> usize {
        if self.small { 6 } else { 8 }
    }
    pub(super) fn target(&self) -> (i32, i32) {
        self.node(1)
    }
    fn island(&self, i: usize) -> &'static Sprite {
        if self.small {
            [
                &art::SMALL_MILL,
                &art::SMALL_GATE,
                &art::SMALL_BEACON,
                &art::SMALL_FORT,
                &art::SMALL_COTTAGE,
                &art::SMALL_WHARF,
            ][i]
        } else {
            [
                &art::MILL,
                &art::GATE,
                &art::COTTAGE,
                &art::BEACON,
                &art::FORT,
                &art::WHARF,
                &art::COTTAGE,
                &art::WHARF,
            ][i]
        }
    }
}

pub(super) fn draw(f: &mut Frame, v: &View, water: &sea::Sea) {
    water.draw(f, v.horizon, sky::NIGHT, v.time);
    let r = v.ring;
    if r.y + r.ry >= -30 {
        lanes(f, v);
        // Paint the furthest land and its reflection first.
        for depth in 0..=r.count() / 2 {
            island(f, v, water, depth);
            if depth > 0 && depth < r.count() / 2 {
                island(f, v, water, r.count() - depth);
            }
        }
        if v.story >= IGNITION {
            ignite(f, v);
        }
        if v.pan > 0.3 {
            rescue(f, v);
        }
    }
    if v.dive > 0. {
        let mut rng = Rng::new(952);
        for _ in 0..75 {
            let x = rng.range(0, f.w());
            let y = rng.range(0, f.h()) - mix(0, f.h(), v.dive);
            let y = y.rem_euclid(f.h().max(1));
            let w = rng.range(3, 24);
            let c = if rng.unit() < 0.1 { SKY_4 } else { BLUE_10 };
            if y >= v.horizon {
                f.rect(x, y, w, 1, c);
            }
        }
    }
    water.rings(f);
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

fn island(f: &mut Frame, v: &View, water: &sea::Sea, i: usize) {
    let r = v.ring;
    let (x, y) = r.node(i);
    let sprite = r.island(i);
    let w = sprite.w();
    let h = sprite.h();
    let dark = i == 1 && v.story < IGNITION;
    let flip = i > r.count() / 2;
    let shade = std::array::from_fn(|j| match j as u8 {
        SKY_3..=SKY_10 | TEAL_1..=TEAL_3 => BLUE_4,
        GOLD_1..=GOLD_3 | ORANGE_2..=ORANGE_3 | WOOD_5..=WOOD_8 | WHITE_1..=WHITE_3 => INDIGO_11,
        other => other,
    });
    let bounds = Rect::new(x - w / 2, y - h, w, h);
    f.draw_with(
        sprite,
        x,
        y - 1,
        &How {
            flip,
            swap: dark.then_some(&shade),
            ..How::default()
        },
    );
    water.reflect(f, bounds, sky::NIGHT, v.time);
    if !dark {
        let lamp_x = if i == r.count() / 2 {
            x + w / 14
        } else {
            x - w / 24
        };
        let color = if i == 1 { SKY_9 } else { GOLD_2 };
        let length = if i == r.count() / 2 { h + 10 } else { h };
        sea::shine(f, lamp_x, y, (w / 11).max(1), length, color, v.time);
        f.lamp(lamp_x, y - h / 3, h / 2 + 3, 145);
        let dock = x + if flip { 2 - w / 2 } else { w / 2 - 2 };
        f.set(dock, y - 5, GOLD_3 | GLOW);
        sea::shine(f, dock, y, 1, h / 2, GOLD_1, v.time + 0.3);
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
    let (x, y) = r.node(if r.small { 4 } else { 3 });
    let phase = (v.time / 13.7).fract();
    let cross = ramp(phase, 0.14, 0.59) - ramp(phase, 0.78, 1.);
    let dest = (x - if r.small { 14 } else { 22 }, y + 2);
    let bx = mix(r.x - r.rx / 3, dest.0, cross);
    let by = mix(r.y - 4, dest.1, cross) - mix(0, 8, (cross * std::f32::consts::PI).sin());
    let signal_y = y - if r.small { 21 } else { 34 };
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
