//! Separate stone and rooftop masks let the grass break the surface first.

use atoll_tide::{
    Frame, GLOW, How, Ink, Rect,
    ease::{smooth, span, wave},
    ink::*,
};

use super::layout::{Island, Place::*};
use crate::{
    art::raise::{REEF_TINY, SPUR_TINY},
    world::{fx, sea},
};

pub(super) fn paint(f: &mut Frame, island: Island, t: f32) {
    let water = island.water;
    let grass = island.grass();
    if grass >= water {
        return;
    }
    let top = island.top();
    let h = island.art.h();
    let x = island.x;
    let full = f.w();
    let clip = Rect::new(0, grass, full, water - grass);
    let stone = grass + island.cliff() - 1;
    f.draw_with(
        island.art,
        x,
        stone,
        &How {
            clip: Some(clip),
            ..How::default()
        },
    );
    // During the overshoot one or two new rock ledges are exposed.
    if stone < water - 1 {
        for u in x - island.width() / 2..x + island.width() / 2 {
            let ink = island.art.get(u - x + island.width() / 2, h - 1);
            if ink != 0 {
                f.rect(u, stone, 1, water - stone, ink);
            }
        }
    }
    let clip = Rect::new(0, top, full, grass - top);
    let lit = island.light();
    let swap: [Ink; 256] = std::array::from_fn(|i| {
        let c = i as Ink;
        if lit >= 0.4 {
            return c;
        }
        match c {
            GOLD_1..=GOLD_3 | ORANGE_3 | WHITE_2 => VIOLET_6,
            SKY_8..=SKY_10 | TEAL_3 => INDIGO_11,
            WOOD_5..=WOOD_8 => VIOLET_11,
            _ => c,
        }
    });
    f.draw_with(
        island.art,
        x,
        top + h - 1,
        &How {
            swap: Some(&swap),
            clip: Some(clip),
            ..How::default()
        },
    );
    if lit > 0. {
        lamps(f, island, t);
    }
}

fn lamps(f: &mut Frame, island: Island, t: f32) {
    let w = island.width();
    let brightness = island.light() * (0.92 + wave(t + island.x as f32, 2.7) * 0.055);
    let light = |f: &mut Frame, u, v, radius: i32, color: Ink| {
        let (x, y) = island.point(u, v);
        let r = (w * radius / 100).max(4);
        f.lamp(x, y, r, (255. * brightness) as u8);
        if brightness > 0.35 {
            f.disc(x, y, (r / 10).max(1), color | GLOW);
            f.set(x, y, WHITE_2 | GLOW);
        }
    };
    match island.place {
        Gate => {
            light(f, 24, 42, 22, GOLD_2);
            light(f, 78, 48, 13, GOLD_2);
            light(f, 85, 48, 12, GOLD_2);
            let (x, y) = island.point(43, 45);
            f.lamp(x, y, w / 4, (185. * brightness) as u8);
            for i in 0..5 {
                let a = t * 1.8 + i as f32 * 1.257;
                let r = w as f32 * (0.029 + 0.009 * i as f32);
                f.set(
                    x + (r * a.cos()) as i32,
                    y + (r * 1.24 * a.sin()) as i32,
                    SKY_10 | GLOW,
                );
            }
        }
        Lighthouse => {
            let (x, y) = island.point(50, 15);
            let angle = wave(t + 0.6, 9.5) * 0.15;
            let intensity = (140. * brightness * (0.7 + 0.3 * wave(t, 6.7))) as u8;
            f.beam(x, y, angle, 0.095, w * 2, intensity);
            f.beam(
                x,
                y,
                std::f32::consts::PI + angle,
                0.075,
                w * 3 / 2,
                intensity / 2,
            );
            light(f, 50, 15, 35, GOLD_3);
            light(f, 50, 40, 10, GOLD_1);
            light(f, 50, 52, 10, GOLD_1);
        }
        Arena => {
            light(f, 26, 45, 16, GOLD_2);
            light(f, 72, 32, 16, GOLD_2);
            light(f, 72, 45, 16, GOLD_2);
            let (x, y) = island.point(50, 53);
            f.lamp(x, y, w / 4, (195. * brightness) as u8);
        }
        Store => {
            light(f, 53, 18, 19, GOLD_2);
            light(f, 73, 34, 20, GOLD_1);
            light(f, 81, 34, 17, GOLD_2);
        }
        Workshop => {
            light(f, 46, 34, 21, GOLD_2);
            light(f, 66, 45, 23, GOLD_1);
        }
    }
}

pub(super) fn reflection(f: &mut Frame, island: Island, cut: i32, t: f32) {
    let y = island.water;
    let length = if island.root.is_none() {
        (cut - y) * 2 / 3
    } else {
        cut - y
    };
    let width = island.width();
    if island.light() > 0. {
        let size = ((width as f32 * 0.068) * island.light()).round() as i32;
        let center = match island.place {
            Gate => {
                sea::shine(f, island.point(43, 0).0, y, size, length, SKY_9, t);
                24
            }
            Lighthouse => 50,
            Arena => 72,
            Store => 75,
            Workshop => 57,
        };
        sea::shine(f, island.point(center, 0).0, y, size, length, GOLD_2, t);
    }
}

pub(super) fn root(f: &mut Frame, island: Island, cut: i32, t: f32) {
    let p = island.phase;
    if p <= 0.0 {
        return;
    }
    let base = island.root.unwrap_or(if island.place == Store {
        &SPUR_TINY
    } else {
        &REEF_TINY
    });
    let far = island.root.is_none();
    let up = smooth(span(p, 0., 0.33));
    let w = base.w();
    let h = base.h();
    let y = cut;
    let glow = (t * 0.36 + island.x as f32 * 0.08).fract();
    let charging = smooth(span(p, 0.04, 0.39));
    let flip = matches!(island.place, Lighthouse | Store);
    for v in 0..h.min(f.h() - y) {
        let wave_y = 1. - v as f32 / h as f32;
        let pulse = (wave_y - glow).abs() < 0.09;
        for u in 0..w {
            let c = base.get(if flip { w - 1 - u } else { u }, v);
            if c == 0 {
                continue;
            }
            let xx = island.x - w / 2 + u;
            let yy = y + v;
            // In the first swell the whole silhouette comes out of the dark.
            // A vertical wipe would leave the point hanging below the surface.
            if p < 0.1 && atoll_tide::bayer(xx, yy) >= (p * 160.) as u8 {
                continue;
            }
            let lit = match c {
                SKY_8..=SKY_10 | TEAL_3 if charging >= wave_y * 0.8 => {
                    if pulse {
                        SKY_10 | GLOW
                    } else {
                        SKY_9 | GLOW
                    }
                }
                SKY_6..=SKY_10 | TEAL_3 | BLUE_18..=BLUE_19 => BLUE_15,
                VIOLET_14..=VIOLET_19 | INDIGO_14 => BLUE_17,
                _ => c,
            };
            let ink = if far || up < 0.35 {
                match lit & !GLOW {
                    SKY_9..=SKY_10 => SKY_6,
                    BLUE_12..=BLUE_19 => BLUE_11,
                    _ => BLUE_8,
                }
            } else {
                lit
            };
            f.set(xx, yy, ink);
        }
    }
    if !far {
        for side in [-1, 1] {
            for i in 0..7 {
                let phase = (t * (0.13 + i as f32 * 0.008)
                    + i as f32 * 0.147
                    + side as f32 * 0.19
                    + island.x as f32 * 0.17)
                    .rem_euclid(1.);
                let yy = y + ((1. - phase) * h as f32 * 0.94) as i32;
                let reach = w as f32 * (0.29 + phase * 0.32);
                let xx = island.x + side * reach as i32 + (wave(t + i as f32, 2.9) * 2.) as i32;
                let r = if i == 0 { 2 } else { i % 2 };
                fx::bubble(f, xx, yy + 3, r, SKY_9);
            }
        }
    }
}
