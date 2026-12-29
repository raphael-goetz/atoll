//! Windows and the luminous gate are painted after the masonry.
use super::{
    camera::{Point, View},
    lagoon::{self, Light},
    yard,
};
use crate::art::title;
use atoll_tide::{
    Frame, GLOW, How, Ink,
    ease::{span, wave},
    ink::*,
};

pub(super) fn arena(f: &mut Frame, v: &View) {
    let (x, y) = v.castle;
    let lit = span(v.open, 0.52, 0.62);
    let muted = unlit();
    f.draw_with(
        &title::CITADEL,
        x,
        y + 5,
        &How {
            swap: (lit < 0.5).then_some(&muted),
            ..How::default()
        },
    );
    f.lamp(x, y - 4, 10, (lit * 176.0) as u8);
    lagoon::mirror(f, v, (x, y + 6), 64, 25);
    if lit > 0.0 {
        lagoon::shine(f, v, (x, y + 6), 4, (27.0 * lit) as i32, Light::Lamp);
    }
    for (dx, base, shade, rim) in [(-11, RED_4, RED_2, RED_8), (12, BLUE_15, BLUE_8, BLUE_19)] {
        let pole = x + dx;
        f.rect(pole, y - 28, 1, 11, PINK_1);
        f.set(pole, y - 29, GOLD_2);
        for i in 1..=11 {
            let gust = wave(v.t - i as f32 * 0.066 + dx as f32, 1.58);
            let top = y - 28 + (gust * i as f32 * 0.15).round() as i32 + i / 7;
            let height = if i < 7 { 5 } else { 10 - i / 2 - 2 };
            f.rect(
                pole + i,
                top,
                1,
                height,
                if gust > 0.52 { shade } else { base },
            );
            f.set(pole + i, top, rim);
        }
    }
}

fn unlit() -> [Ink; 256] {
    std::array::from_fn(|i| match i as Ink {
        GOLD_1..=GOLD_3 | ORANGE_2 | ORANGE_3 => INDIGO_2,
        _ => i as Ink,
    })
}

pub(super) fn workshop(f: &mut Frame, v: &View) {
    let (x, y) = v.yard;
    let lights = span(v.open, 0.61, 0.93);
    yard::draw(f, v.t, x, y, v.dawn, lights);
    lagoon::mirror(f, v, (x, y + 12), 128, 42);
    for (i, dx) in [4, 16, 32, 41].into_iter().enumerate() {
        let extent = span(lights, i as f32 * 0.25, i as f32 * 0.25 + 0.22);
        lagoon::shine(
            f,
            v,
            (x + dx, y + 12),
            4,
            ((19 + i * 4) as f32 * extent) as i32,
            Light::Lamp,
        );
    }
    if v.dawn {
        lagoon::shine(f, v, (x - 32, y + 12), 5, 32, Light::Lamp);
    }
}

pub(super) fn lighthouse(f: &mut Frame, v: &View, answer: f32) {
    let (x, y) = v.gate;
    let (sprite, bottom) = if v.close {
        (&title::HEADLAND, y + 16)
    } else {
        (&title::BEACON, y + 11)
    };
    let lamp = span(v.open, 0.29, 0.36);
    let energy = span(v.open, 0.40, 0.68);
    let (lx, ly) = v.beacon();
    let angle = v.t * 0.54;
    let turn = angle.cos();
    let flare = angle.sin().max(0.0).powi(10);
    if !v.dawn {
        let tilt = 0.11 * angle.sin();
        let direction = if turn > 0.0 {
            tilt
        } else {
            std::f32::consts::PI - tilt
        };
        f.beam(
            lx,
            ly,
            direction,
            0.11,
            (turn.abs() * 123.0) as i32,
            (lamp * 171.0) as u8,
        );
    }
    let muted = unlit();
    f.draw_with(
        sprite,
        x,
        bottom,
        &How {
            swap: (lamp < 0.5).then_some(&muted),
            ..How::default()
        },
    );
    if lamp > 0.0 {
        let peak = flare.max(answer);
        let glint = lx + (turn * 4.0).round() as i32;
        f.lamp(
            glint,
            ly,
            16 + (peak * 14.0) as i32,
            (lamp * (180.0 + peak * 74.0)) as u8,
        );
        f.rect(glint, ly - 1, 2, 3, GOLD_3 | GLOW);
        if peak > 0.36 {
            let extent = (peak * 12.0) as i32;
            f.line(lx - extent, ly, lx + extent, ly, GOLD_3 | GLOW);
            f.disc(lx, ly, (peak * 3.0) as i32, WHITE_2 | GLOW);
        }
    }
    let (gx, gy) = v.portal();
    magic(f, v, (gx, gy), energy);
    lagoon::mirror(
        f,
        v,
        (x, bottom + 1),
        sprite.w() - 2,
        if v.close { 64 } else { 43 },
    );
    lagoon::shine(
        f,
        v,
        (lx + 2, bottom + 1),
        6,
        ((59.0 + 30.0 * answer) * lamp) as i32,
        Light::Lamp,
    );
    lagoon::shine(
        f,
        v,
        (gx, bottom + 1),
        8,
        ((v.h - bottom) as f32 * energy * 0.89) as i32,
        Light::Gate,
    );
}

fn magic(f: &mut Frame, v: &View, (x, y): Point, energy: f32) {
    let (rx, ry) = if v.close { (10, 16) } else { (7, 11) };
    let pulse = wave(v.t, 3.8);
    for dy in -ry..=ry {
        let ny = dy as f32 / ry as f32;
        let half = if ny < -0.37 {
            (rx as f32 * (1.0 - ((ny + 0.37) / 0.67).powi(2)).sqrt()).round() as i32
        } else {
            rx
        };
        for dx in -half..half {
            let nx = (dx as f32 + 0.5) / rx as f32;
            let distance = (nx * nx + ny * ny).sqrt();
            let phase = ny.atan2(nx) * 2.0 + distance * 10.0 + v.t * 2.7;
            let light = phase.sin() + 0.22 * pulse;
            let ink = if distance > energy * 1.52 {
                INDIGO_4
            } else if distance > energy * 1.52 - 0.09 || distance < 0.11 {
                SKY_10
            } else if distance > 1.17 || light < -0.57 {
                SKY_6
            } else if light < 0.18 {
                SKY_9
            } else {
                TEAL_3
            };
            f.set(x + dx, y + dy, ink | GLOW);
        }
    }
    if energy > 0.0 {
        f.lamp(x, y, ry + 12, (energy * (179.0 + 38.0 * pulse)) as u8);
        for i in 0..8 {
            let p = (v.t * 0.37 + i as f32 / 8.0).fract();
            let u = (wave(v.t + i as f32 * 3.7, 5.1) * (rx + 4) as f32) as i32;
            let row = y + ry - (p * (ry * 3) as f32) as i32;
            if p < energy * 0.85 {
                f.set(x + u, row, SKY_10 | GLOW);
            }
        }
        let edge = rx + (pulse * 2.0) as i32;
        f.rect(x - edge, y + ry, edge * 2, 1, SKY_9 | GLOW);
        f.rect(x - edge / 2, y + ry + 1, edge, 1, TEAL_3 | GLOW);
    }
}
