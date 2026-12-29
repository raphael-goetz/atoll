//! Stonework, the projection well and the two cartographers.

use crate::art::map::*;
use atoll_tide::{Frame, GLOW, How, Ink, ease::wave, ink::*};

use super::{Layout, harbour::sparkle};

pub(super) fn stage(f: &mut Frame, l: &Layout) {
    let (w, h) = (f.w(), f.h());
    let floor = h - 1 + (l.flight * 165.) as i32;
    f.draw(&RAILING, w / 2, floor);
    if !l.compact {
        let x = -((l.flight * 80.) as i32);
        // Continue just the masonry shaft on deep landscape canvases.
        for y in 270..floor - 58 {
            for dx in 0..28 {
                let ink = PILLAR.get(dx, 148 + (y - 270) % 52);
                if ink != 0 {
                    f.set(x + dx, y, ink);
                }
            }
        }
        f.draw(&PILLAR, x + 33, 269);
        f.lamp(x + 47, 67, 34, (200. + wave(l.time, 3.1) * 12.) as u8);
        let scope = w - 33 - x;
        let base = floor - 25;
        if scope - l.x > 166 {
            f.draw(&TELESCOPE, scope, base);
            if wave(l.time + 0.1, 7.3) > 0.993 {
                sparkle(f, scope - 22, base - 96);
            }
        }
    }
    table(f, l);
}

fn oval(f: &mut Frame, x: i32, y: i32, rx: i32, ry: i32, ink: Ink) {
    for dy in -ry..=ry {
        let half = ((rx * rx * (ry * ry - dy * dy)) as u32).isqrt() as i32 / ry;
        f.rect(x - half, y + dy, half * 2 + 1, 1, ink);
    }
}

fn table(f: &mut Frame, l: &Layout) {
    let (x, y) = (l.x, l.table);
    let r = if l.compact { 43 } else { 72 };
    let base = if l.compact { 32 } else { 43 };
    let t = l.time;
    for row in 0..28 {
        let half = r + 15 - row;
        for side in [-1, 1] {
            let a = x + side * half;
            f.line(
                a,
                y + base + row - 9,
                a + side * 15,
                y + base + row - 9,
                BLUE_13,
            );
            f.line(
                a,
                y + base + row - 9,
                a + side * 5,
                y + base + row - 9,
                SKY_8,
            );
        }
    }
    oval(f, x, y + base + 2, r - 7, 7, INDIGO_1);
    // Each front facet has its own cap and foot. The central paving
    // picks up a narrow shaft of blue light through the lower moulding.
    for row in 0..base {
        let bevel = if (7..base - 5).contains(&row) { 0 } else { 6 };
        let width = r * 2 / 3 + bevel;
        for i in -width..=width {
            let slice = ((i + width) * 8) / (width * 2 + 1);
            let edge = (i + width) * 8 % (2 * width + 1) <= 7;
            let col = if edge || row < 14 {
                INDIGO_2
            } else if row == base - 5 {
                VIOLET_14
            } else if slice % 2 == 0 {
                INDIGO_7
            } else {
                INDIGO_5
            };
            f.set(x + i, y + row + 4 - i * i * 5 / (width * width), col);
        }
    }
    for row in (0..=12).rev() {
        let stone = if row == 12 { INDIGO_1 } else { VIOLET_8 };
        oval(f, x, y + row, r, 10, stone);
    }
    for i in -r..=r {
        let edge = (i + r) * 12 % (2 * r + 1);
        let curve = ((r * r - i * i) as u32).isqrt() as i32 * 10 / r;
        let colour = if edge < 12 {
            INDIGO_5
        } else if (i + r) * 12 / (2 * r + 1) % 2 == 0 {
            INDIGO_7
        } else {
            VIOLET_8
        };
        f.rect(x + i, y + curve, 1, 11, colour);
    }
    oval(f, x, y, r, 10, SKY_10 | GLOW);
    oval(f, x, y, r - 3, 9, BLUE_15);
    oval(f, x, y, r - 9, 8, SKY_9);
    for i in 0..24 {
        let angle = i as f32 * std::f32::consts::TAU / 24.;
        let (s, c) = angle.sin_cos();
        let tick = if i % 3 == 0 { SKY_10 | GLOW } else { SKY_8 };
        f.line(
            x + (c * (r - 8) as f32) as i32,
            y + (s * 8.) as i32,
            x + (c * (r - 2) as f32) as i32,
            y + (s * 9.) as i32,
            tick,
        );
    }
    for i in 0..3 {
        let pulse = (t * 0.49 + i as f32 / 3.).fract();
        let size = (pulse * (r - 10) as f32) as i32;
        let ry = (pulse * 8.) as i32 + 1;
        oval(
            f,
            x,
            y,
            size,
            ry,
            if pulse < 0.7 { SKY_10 | GLOW } else { SKY_9 },
        );
        oval(f, x, y, (size - 4).max(0), ry.max(2) - 1, SKY_9);
    }
    oval(f, x, y, r / 5, 2, SKY_10 | GLOW);
    f.lamp(x, y, r + 8, 150);
}

fn pose(time: f32, period: f32, offset: f32) -> usize {
    let t = (time + offset).rem_euclid(period);
    if t < 0.14 {
        return 1;
    }
    let step = ((t - 1.6) * 12.).floor() as i32;
    let gesture = [2, 2, 0, 4, 3, 3, 3, 4, 4, 4, 4, 4, 0];
    gesture.get(step as usize).copied().unwrap_or(0)
}

pub(super) fn builders(f: &mut Frame, l: &Layout) {
    let (w, h) = (f.w(), f.h());
    let t = l.time;
    let base = h - 1 + (l.flight * 155.) as i32;
    let (red, blue) = if l.compact {
        (&SMALL_RED, &SMALL_BLUE)
    } else {
        (&RED, &BLUE)
    };
    let mut swap = std::array::from_fn(|i| i as Ink);
    for (i, (a, b)) in [
        (SKY_9, ORANGE_3),
        (SKY_10, GOLD_3),
        (TEAL_3, GOLD_2),
        (WHITE_3, WHITE_2),
        (SKY_6, ORANGE_2),
    ]
    .into_iter()
    .enumerate()
    {
        if l.colour > 0.35 + i as f32 * 0.1 {
            swap[a as usize] = b;
        }
    }
    let how = How {
        swap: Some(&swap),
        ..How::default()
    };
    let distance = if l.compact { 62 } else { 104 };
    let left = (l.x - distance).max(red.at(0).w() / 2);
    let right = (l.x + distance).min(w - blue.at(0).w() / 2);
    if !l.compact {
        f.draw(&LANTERN, l.x + 41, l.table + 8);
        f.lamp(l.x + 54, l.table - 6, 26, (172. + wave(t, 2.8) * 20.) as u8);
        if left > 87 {
            f.draw(&SCROLLS, left - 53, base - 7);
        }
    }
    f.draw_with(red.at(pose(t, 5.7, 0.7)), left, base - 5, &how);
    f.draw_with(blue.at(pose(t, 7.3, 3.2)), right, base - 16, &how);
    if !l.compact && right < w - 70 {
        f.draw(&BOOKS, right + 34, base - 4);
    }
    let reach = if l.compact { 25 } else { 48 };
    let glint = (120. + 80. * l.colour + 20. * wave(t, 4.2)) as u8;
    f.lamp(left + reach / 2, base - reach, reach, glint);
    f.lamp(right - reach / 2, base - reach * 2 + 10, reach, glint);
}
