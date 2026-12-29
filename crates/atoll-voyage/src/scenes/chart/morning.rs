//! The chart tips away behind the lifting fog. Its landmarks reappear
//! in profile across the water, just as the first sun clears the sea.
use super::Map;
use crate::{
    art::chart::*,
    folk::{self, Bird},
};
use atoll_tide::{
    Frame, GLOW, Rng, bayer,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn horizon(f: &mut Frame, map: Map, t: f32, rise: f32) {
    let a = map.area;
    let edge = a.y + (a.h as f32 * rise * 0.56) as i32;
    let front = a.y + ((a.h + 48) as f32 * rise) as i32;
    let sun = a.x + a.w * 3 / 5;
    let r = if map.small { 15 } else { 22 };
    let sun_y = edge + r - (smooth(span(rise, 0.12, 1.0)) * r as f32 * 1.25) as i32;
    let sky = [
        INDIGO_8, VIOLET_5, VIOLET_7, PINK_6, PINK_7, RED_8, WOOD_5, WOOD_8,
    ];
    let h = (edge - a.y).max(1);
    for y in a.y..edge {
        let band = (y - a.y) * 7 * 64 / h;
        let v = band / 64 * 16 + (band % 64 - 48).max(0);
        let i = (v / 16) as usize;
        for (x, pixel) in f.row(y).iter_mut().enumerate() {
            *pixel = sky[i + usize::from(i32::from(bayer(x as i32, y)) < v % 16)];
        }
    }
    for (x, y, w) in [
        (sun - 150, edge - 63, 92),
        (sun + 102, edge - 78, 76),
        (sun - 64, edge - 38, 64),
    ] {
        let drift = (wave(t + x as f32, 23.0) * 9.0) as i32;
        slab(f, x + drift, y, w);
    }
    for dy in -2 * r..2 * r {
        for dx in -2 * r..2 * r {
            let d = dx.abs().max(dy.abs());
            if d <= r {
                f.set(sun + dx, sun_y + dy, WHITE_2 | GLOW);
            } else if d < r + 4 || d < r + 10 && (dx + dy) % 2 == 0 {
                f.set(sun + dx, sun_y + dy, GOLD_2 | GLOW);
            }
        }
    }
    f.lamp(sun, sun_y, r * 4, 231);
    let island_x = sun - 42;
    f.draw(&SHORELINE, island_x, edge - 1);
    f.lamp(island_x - 137, edge - 28, 15, 211);
    let mut random = Rng::new(4426);
    for y in edge..front.min(f.h()) {
        let d = y - edge;
        let sheet = (d * 7 / a.h.max(1)).clamp(0, 3) as usize;
        let water = [VIOLET_7, VIOLET_5, INDIGO_7, INDIGO_5][sheet];
        let ripple = [PINK_7, MAGENTA_3, VIOLET_11, VIOLET_8][sheet];
        f.row(y).fill(water);
        let shift = (wave(t * 5.0 + y as f32, 7.3) * 3.0) as i32;
        let mut x = a.x - 60;
        while x < f.w() {
            let width = random.range(3, 14) + d / 8;
            let source = f.get(x + shift, edge - 1 - d / 2);
            let ink = if d < 65
                && matches!(source,INDIGO_1..=INDIGO_6 | BLUE_1..=BLUE_6 | VIOLET_1..=VIOLET_4)
            {
                INDIGO_3
            } else {
                ripple
            };
            f.rect(x + shift, y, width, 1, ink);
            x += width + random.range(4, 26);
        }
        let width = (r + random.range(-9, 9) + d / 4).max(2);
        let x = sun + shift + random.range(-5, 5);
        let c = if d % 5 == 1 {
            PINK_8
        } else if d % 3 == 0 {
            GOLD_3
        } else {
            WOOD_5
        };
        f.rect(x - width / 2, y, width, 1, c | GLOW);
        f.rect(x - width, y, random.range(2, 8), 1, PINK_10);
        f.rect(x + width / 2 + 5, y, random.range(3, 12), 1, RED_9);
    }
    if rise > 0.42 {
        let bx = sun - (a.w / 4) + (t * 1.7).rem_euclid(28.0) as i32;
        let by = edge + ((front - edge) * 2 / 5).min(62);
        folk::boat(f, 1, t, bx, by, false);
        for j in 1..6 {
            f.rect(
                bx - 12 + shift(t, j),
                by + j * 2,
                22 - j * 2,
                1,
                if j < 3 { INDIGO_3 } else { VIOLET_7 },
            );
        }
        folk::tern_small(f, Bird::Glide, t, sun + 29 + shift(t, 2), edge - 40, false);
    }
    for k in -1..=f.w() / 210 + 1 {
        f.draw(fog_bank(k), k * 210 + shift(t, k), front + 6);
    }
}

fn slab(f: &mut Frame, x: i32, y: i32, w: i32) {
    for (u, v, width, h) in [
        (0, 0, w, 6),
        (-w / 4, 6, w / 3, 6),
        (w / 8, 6, w / 2, 10),
        (w / 7, 16, w / 4, 5),
    ] {
        f.rect(x + u - width / 2, y - v - h, width, h, PINK_6);
        f.rect(x + u - width / 2, y - v - h, width, 2, RED_9);
        f.rect(x + u + width / 2 - 2, y - v - h, 2, h, RED_8);
    }
    f.rect(x - w / 2 - 12, y + 2, w / 2, 2, VIOLET_7);
    f.rect(x + w / 4, y + 2, w / 2, 2, PINK_6);
}

fn shift(t: f32, k: i32) -> i32 {
    (wave(t + k as f32, 8.0) * 5.0) as i32
}

fn fog_bank(k: i32) -> &'static atoll_tide::Sprite {
    if k % 2 == 0 { &ROLL } else { &BANK }
}
