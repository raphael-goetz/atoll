//! The lighthouse seen through a square, recessed window.

use super::Layout;
use atoll_tide::{Frame, GLOW, Rng, ease::wave, ink::*};

pub(super) fn draw(f: &mut Frame, l: Layout, t: f32) {
    let (w, h) = if l.wide && (l.grid.x < 112 || f.h() < 170) {
        (64, 48)
    } else if l.wide {
        (80, 64)
    } else if f.w() >= 180 {
        (48, 48)
    } else {
        (32, 32)
    };
    let x = if l.wide {
        let edge = (f.w() - 8) / 16 * 16;
        (edge - w).max(l.grid.right() + 10)
    } else {
        f.w() - w - 3
    };
    let y = if l.stacked {
        l.frames.y - h - 7
    } else if l.wide {
        l.feet + 1 - h - 80
    } else if f.w() - l.customer > w + 24 {
        (l.feet - h) / 2
    } else {
        l.feet + 1 - h - if l.head > 16 { 64 } else { 48 }
    };
    if y < 0 {
        return;
    }
    f.rect(x - 3, y - 3, w + 6, h + 7, VIOLET_1);
    f.rect(x - 2, y - 2, w + 4, h + 4, RED_2);
    f.rect(x - 1, y - 1, w + 2, h + 2, ORANGE_2);
    if l.wide {
        f.rect(x - 5, y - 6, w + 10, 5, RED_1);
        f.rect(x - 5, y - 6, w + 10, 1, ORANGE_2);
        f.rect(x - 2, y - 3, w + 4, 2, RED_3);
        for u in [x - 4, x + w + 1] {
            for v in [y - 5, y + h - 1] {
                f.rect(u, v, 3, 3, ORANGE_2);
                f.rect(u, v, 2, 2, GOLD_2);
            }
        }
    }
    f.rect(x, y, w, h, BLUE_2);
    let horizon = y + h * 3 / 4;
    for (dy, ink) in [
        (h / 3, INDIGO_4),
        (h / 2, INDIGO_8),
        (h * 5 / 8, VIOLET_9),
        (h * 11 / 16, VIOLET_15),
    ] {
        f.rect(x, y + dy, w, h - dy, ink | GLOW);
    }
    let moon = x + 3 * w / 4;
    let r = (h / 12).max(2);
    for (d, c) in [(r + 4, INDIGO_5), (r + 2, INDIGO_12), (r, GOLD_3)] {
        f.rect(moon - d, y + h / 5 - d, 2 * d, 2 * d, c | GLOW);
    }
    f.rect(x, y + h / 3, w / 4, 4, VIOLET_13 | GLOW);
    f.rect(x + w / 8, y + h / 3 - 3, w / 5, 3, VIOLET_13 | GLOW);
    f.rect(x + w / 2, y + h / 2 - 2, w / 2, 4, VIOLET_13 | GLOW);
    f.rect(x + 3 * w / 4, y + h / 2 - 5, w / 4, 3, VIOLET_16 | GLOW);
    for i in [3, 11, 17, 28, 37, 42] {
        if i < w / 2 {
            f.set(x + i, y + 2 + i * 11 % (h / 4), WHITE_2 | GLOW);
        }
    }
    if l.wide {
        let star = x + 15;
        let v = y + 9;
        let length = if wave(t, 3.8) > 0.36 { 2 } else { 1 };
        f.rect(star - length, v, 2 * length + 1, 1, SKY_10 | GLOW);
        f.rect(star, v - length, 1, 2 * length + 1, WHITE_2 | GLOW);
    }
    f.rect(x, horizon, w, y + h - horizon, BLUE_6 | GLOW);
    let mut rng = Rng::new(72);
    for j in horizon..y + h {
        let u = moon + (wave(t + j as f32 * 0.42, 3.8) * 2.) as i32;
        let half = rng.range(1, r + 2);
        f.rect(
            u - half,
            j,
            2 * half,
            1,
            if j % 3 == 0 {
                PINK_7 | GLOW
            } else {
                GOLD_2 | GLOW
            },
        );
        let i = rng.range(x, x + w / 2);
        let glint = if j % 4 == 0 { INDIGO_13 } else { BLUE_12 };
        f.rect(i, j, rng.range(2, 7), 1, glint | GLOW);
        if w >= 48 {
            let streak = (wave(t * 0.9 + j as f32, 3.2) * 2.).round() as i32;
            f.rect(
                x + w / 3 + streak,
                j,
                if j % 2 == 0 { 3 } else { 1 },
                1,
                if j % 3 == 0 {
                    GOLD_2 | GLOW
                } else {
                    VIOLET_13 | GLOW
                },
            );
        }
    }
    let bx = x + w / 3;
    let by = horizon - h / 3;
    let width = (h / 10).max(3);
    f.rect(bx - width * 2, horizon - 4, width * 4, 4, INDIGO_1);
    f.rect(bx - width, horizon - 6, width * 2, 3, LEAF_4);
    if w >= 48 {
        f.rect(bx - width * 2 - 2, horizon - 2, width * 4 + 5, 2, INDIGO_5);
        f.rect(bx - width * 2 + 1, horizon - 5, 4, 2, LEAF_1);
        f.rect(bx - width - 2, horizon - 9, 1, 4, WOOD_1);
        f.rect(bx - width - 4, horizon - 11, 4, 4, LEAF_1);
        f.rect(bx - width - 4, horizon - 11, 4, 1, LEAF_4);
    }
    f.rect(bx - width / 2, by, width, horizon - by - 4, WHITE_1 | GLOW);
    f.rect(bx - width / 2, by + width, width, width / 2, RED_7 | GLOW);
    f.rect(bx - width / 2 - 1, by - 3, width + 2, 4, BLUE_1);
    f.rect(bx - width / 2, by - 2, width, 3, GOLD_2 | GLOW);
    f.rect(bx - width / 2 - 1, by - 5, width + 2, 2, BLUE_12 | GLOW);
    if w >= 48 {
        f.rect(bx - 1, by + 2, 2, 2, SKY_1);
        f.rect(bx - 1, horizon - 8, 2, 3, RED_1);
        f.rect(bx - 1, by - 7, 2, 2, BLUE_7);
        f.rect(bx - width / 2, by, 1, 2, ORANGE_3);
        f.set(bx, by - 1, WHITE_2 | GLOW);
    }
    let sweep = wave(t + 0.9, 7.6);
    let length = if sweep > 0. { x + w - bx } else { bx - x };
    for d in width / 2..(sweep.abs() * length as f32) as i32 {
        let dx = if sweep > 0. { d } else { -d };
        f.rect(
            bx + dx,
            by - 1 - d / 7,
            1,
            2 + d / 7,
            if d < 13 {
                GOLD_3 | GLOW
            } else {
                VIOLET_18 | GLOW
            },
        );
    }
    f.lamp(bx, by, 14, 170);
    f.rect(x - 4, y + h + 1, w + 8, 4, RED_1);
    f.rect(x - 4, y + h + 1, w + 8, 1, ORANGE_3);
    f.rect(x - 4, y + h + 2, w + 8, 1, RED_4);
}
