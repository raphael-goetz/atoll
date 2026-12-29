//! The brushmaker's cottage and the tower next door, from scaffold to market.

use crate::art::{dawn, title};
use atoll_tide::{
    Frame, GLOW,
    ease::{lerp, smooth, span, wave},
    ink::*,
};

/// Centre of the grass at (x, y). The last rock touches the water at y + 11.
pub(crate) fn draw(f: &mut Frame, t: f32, x: i32, y: i32, dawn: bool, evening: f32) {
    if x < -66 || x >= f.w() + 66 {
        return;
    }
    if dawn {
        f.draw(&dawn::YARD, x, y + 11);
        banner(f, t, x - 27, y - 66);
        f.lamp(x - 31, y - 27, 16, 104);
    } else {
        crane(f, t, x, y);
        windows(f, t, x, y, evening);
    }
    chimney(f, t, x + 39, y - 36, dawn);
}

fn crane(f: &mut Frame, t: f32, x: i32, y: i32) {
    // Lay two ends, then the keystone. The completed course sinks one pixel
    // at a time behind the scaffolding, so the next row joins it seamlessly.
    let course = (t / 11.6 + 2.32).rem_euclid(3.0);
    let p = course.fract();
    let bed = y - 26 + (2.0 * course) as i32;
    let sites = [-37, -17, -27];
    for (i, dx) in sites.into_iter().enumerate() {
        let stone = title::YARDSTONE.at(((dx + 37) / 10) as usize);
        f.draw(stone, x + dx, bed + 5);
        if course >= i as f32 + 0.6 {
            f.draw(stone, x + dx, bed - 1);
        }
    }

    // The next stone rises into view behind the loading platform.
    let pallet = x - 52;
    let block = title::YARDSTONE.at(3);
    f.draw(
        block,
        pallet,
        y - 5 - (6.0 * smooth(span(p, 0.65, 0.86))).round() as i32,
    );
    f.draw(&title::YARD, x, y + 11);

    let target = x + sites[course as usize];
    let slide = smooth(span(p, 0.17, 0.46)) - smooth(span(p, 0.7, 0.87));
    let pulley = lerp(pallet as f32, target as f32, slide).round() as i32;
    let rail = y - 56 + (0.27 * (pulley - x + 55) as f32).round() as i32;
    let swing = wave(span(p, 0.17, 0.52), 1.0) - wave(span(p, 0.7, 0.93), 1.0);
    let load = pulley - (1.8 * swing).round() as i32;
    let lift = smooth(span(p, 0.03, 0.22)) - smooth(span(p, 0.84, 0.99));
    let lower = smooth(span(p, 0.45, 0.6)) - smooth(span(p, 0.64, 0.73));
    let high = lerp((y - 11) as f32, (y - 36) as f32, lift);
    let bottom = lerp(high, (bed - 1) as f32, lower).round() as i32;

    f.line(pulley, rail, load, bottom - 8, PINK_1);
    f.rect(pulley - 1, rail - 1, 3, 3, RED_1);
    f.set(pulley, rail, ORANGE_3);
    f.line(load, bottom - 9, load - 4, bottom - 6, RED_2);
    f.line(load, bottom - 9, load + 3, bottom - 6, PINK_1);
    f.rect(load - 1, bottom - 10, 2, 2, ORANGE_2);
    if p < 0.6 {
        f.draw(block, load, bottom);
    } else if p < 0.66 {
        let age = span(p, 0.6, 0.66);
        let rise = (3.0 * wave(age, 2.0)).round() as i32;
        for side in [-1, 1] {
            let tx = target + side * (5 + (4.0 * age) as i32);
            f.rect(tx, bed - rise, 2, 1, WOOD_7);
            f.set(tx + side, bed - rise - 2, PINK_9);
        }
    }
}

fn windows(f: &mut Frame, t: f32, x: i32, y: i32, evening: f32) {
    for (dx, dy, size, start) in [
        (4, -8, 1, 0.05),
        (16, -19, 1, 0.3),
        (32, -8, 2, 0.55),
        (41, -8, 2, 0.8),
    ] {
        let lit = span(evening, start, start + 0.15);
        if lit == 0.0 {
            continue;
        }
        let pulse = wave(t + dx as f32, 2.7) + wave(t, 0.57) * 0.32;
        let glass = if lit < 0.5 {
            ORANGE_2
        } else if pulse > 0.55 {
            GOLD_2
        } else {
            GOLD_1
        };
        let (cx, cy) = (x + dx, y + dy);
        f.rect(
            cx - size,
            cy - size,
            size * 2 + 1,
            size * 2 + 1,
            glass | GLOW,
        );
        f.rect(cx, cy - size, 1, size * 2 + 1, ORANGE_2);
        f.rect(cx - size, cy, size * 2 + 1, 1, ORANGE_2);
        f.set(cx - size, cy + 1, GOLD_3 | GLOW);
        f.lamp(cx, cy, 10, (lit * (180.0 + 26.0 * pulse)) as u8);
    }
}

fn chimney(f: &mut Frame, t: f32, x: i32, y: i32, dawn: bool) {
    let (shade, rim) = if dawn {
        (VIOLET_17, PINK_11)
    } else {
        (VIOLET_11, PINK_9)
    };
    for i in 0..5 {
        let age = (t / 5.3 + i as f32 * 0.2).fract();
        let dx = 22.0 * age * age + 2.0 * wave(t - age, 2.8);
        let cx = x + dx.round() as i32;
        let cy = y - (age * 21.0).round() as i32;
        let radius = if age > 0.15 && age < 0.67 { 2 } else { 1 };
        f.disc(cx, cy, radius, shade);
        f.rect(cx - radius, cy - 1, radius + 1, 1, rim);
    }
}

fn banner(f: &mut Frame, t: f32, x: i32, y: i32) {
    for i in 0..52 {
        let s = i as f32;
        let fold = wave(t - s * 0.064, 2.1);
        let ripple = wave(t - s * 0.053, 1.19);
        let dy = (s / 52.0 * (3.6 * fold + 1.5 * ripple)).round() as i32;
        let top = y + dy + (i / 18);
        let cloth = if fold > 0.45 { RED_4 } else { RED_6 };
        if i < 38 {
            let height = 7 - i / 17;
            f.rect(x + i, top, 1, height, cloth);
            f.set(x + i, top, RED_8);
            f.set(x + i, top + height - 1, RED_3);
        } else {
            f.rect(x + i, top, 1, 2, RED_6);
            if i < 48 {
                f.rect(x + i, top + 3 + (i - 38) / 5, 1, 2, cloth);
            }
        }
    }
}
