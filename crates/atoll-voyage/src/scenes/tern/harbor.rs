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
            y: y - mix(0, h + ry, dive),
            rx: rx + mix(0, w / 3, dive),
            ry: ry + mix(0, h / 5, dive),
            small,
        }
    }
    fn point(&self, turn: f32) -> (i32, i32) {
        let a = turn * TAU;
        (
            self.x + mix(0, if self.small { -self.rx } else { self.rx }, a.sin()),
            self.y - mix(0, self.ry, a.cos()),
        )
    }
    fn count(&self) -> usize {
        if self.small { 6 } else { 8 }
    }
    pub(super) fn target(&self) -> (i32, i32) {
        self.point(1. / self.count() as f32)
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
            f.rect(x, y, w, 1, c);
        }
    }
    water.rings(f);
}

fn lanes(f: &mut Frame, v: &View) {
    let r = v.ring;
    let n = r.count() as f32;
    let join = ramp(v.story, IGNITION, IGNITION + 0.014);
    let mut last = r.point(0.);
    for i in 1..=240 {
        let turn = i as f32 / 240.;
        let (x, y) = r.point(turn);
        let connected = (turn * n - 1.).abs() > 0.68 * (1. - join) || join >= 1.;
        let base = if connected { BLUE_13 } else { BLUE_7 };
        f.line(last.0, last.1 + 1, x, y + 1, base);
        if connected {
            let c = if wave(v.time - turn * 17., 3.8) > 0.8 {
                SKY_9
            } else {
                SKY_8
            };
            f.line(last.0, last.1, x, y, c | GLOW);
        }
        last = (x, y);
    }
    for i in 0..5 {
        let turn = (v.time / (25. + i as f32 * 2.7) + i as f32 * 0.23).fract();
        if (turn * n - 1.).abs() < 0.8 && join < 1. {
            continue;
        }
        let (x, y) = r.point(turn);
        let (sx, sy) = r.point(turn - 0.017);
        f.line(sx, sy, x, y, TEAL_3 | GLOW);
        f.rect(x - 2, y - 1, 5, 1, SKY_10 | GLOW);
        f.rect(x - 1, y - 2, 2, 2, WHITE_3 | GLOW);
        f.lamp(x, y, 10, 165);
        sea::shine(f, x, y + 1, 1, 8, SKY_9, v.time);
    }
}

fn island(f: &mut Frame, v: &View, water: &sea::Sea, i: usize) {
    let r = v.ring;
    let (x, y) = r.point(i as f32 / r.count() as f32);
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
    let (x, y) = r.point(0.5 + if r.small { 1. } else { -1. } / r.count() as f32);
    let phase = (v.time / 13.7).fract();
    let cross = ramp(phase, 0.14, 0.59) - ramp(phase, 0.78, 1.);
    let dest = (x - if r.small { 14 } else { 22 }, y + 2);
    let bx = mix(r.x - r.rx / 3, dest.0, cross);
    let by = mix(r.y - 4, dest.1, cross) - mix(0, 8, (cross * std::f32::consts::PI).sin());
    let signal_y = y - if r.small { 21 } else { 34 };
    if phase < 0.58 && wave(v.time, 0.82) > -0.2 {
        f.disc(x, signal_y, 3, RED_7 | GLOW);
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
