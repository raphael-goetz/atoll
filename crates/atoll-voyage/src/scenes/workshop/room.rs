//! Mortised beams, a moving pool of lamplight and the treasures on display.

use super::{Layout, Picture, art, window};
use atoll_tide::{Frame, GLOW, Rng, bayer, ease::wave, ink::*};

pub(super) fn draw(f: &mut Frame, l: Layout, t: f32, keepsake: &Picture, distance: f32) {
    let cx = f.w() / 2;
    let base = l.feet - 11;
    let y = if l.stacked {
        l.grid.y - 37
    } else {
        l.grid.y - 46
    };
    let post = l.grid.x - 56;
    let lamp_x = if l.stacked { 21 } else { l.grid.x - 34 };
    let sway = (wave(t, 4.7) * 6.).round() as i32;
    wall(f, y, base, post);
    let lamp_y = l.grid.y - 11;
    spill(f, lamp_x + sway, lamp_y - 10, sway, base);
    floor(f, l, base, cx, sway);
    if !l.small && !l.stacked {
        tools(f, l.grid.right() + 9, l.grid.y + 1);
    }
    let cabinet = if l.stacked {
        l.grid.x - 42
    } else {
        (post - 62).max(0)
    };
    f.draw(&art::CABINET, cabinet, base + 2);
    spark(f, cabinet + 32, base - 109, t + 2., 7.1);
    spark(f, cabinet - 14, base - 79, t, 4.7);
    spark(f, cabinet - 17, base - 46, t + 0.9, 8.1);
    if distance == 0. {
        window::draw(f, l, t);
    }
    let table = if l.stacked { f.w() + 34 } else { f.w() - 57 };
    f.draw(&art::BENCH, table, base + 3);
    if !l.stacked {
        dragon(f, table - 15, base - 29, t);
        if keepsake != &Picture::EMPTY {
            display(f, table + 8, base - 29, keepsake);
        }
    } else if keepsake != &Picture::EMPTY {
        display(f, cx - 14, l.pots.bottom() + 23, keepsake);
    }
    lamp(f, lamp_x, lamp_y, sway, t);
    f.lamp(cx + sway, base + 10, 116, 179);
    f.lamp(l.customer, l.feet - 38, 58, 143);
    f.lamp(l.artist, l.feet - 40, 56, 120);
    f.lamp(cabinet + 10, base - 92, 99, 99);
    f.lamp(table - 10, base - 42, 55, 109);
}

// Warm the plaster in distinct ink bands. The cast light below also
// reaches the furniture and follows the swing of the lantern.
fn spill(f: &mut Frame, x: i32, y: i32, sway: i32, base: i32) {
    let w = f.w();
    for j in (y - 7).max(0)..base {
        let depth = j - y;
        let half = 12 + depth * 2 / 3;
        let center = x + sway * depth / 50;
        let row = f.row(j);
        for i in (center - half).max(0)..=(center + half).min(w - 1) {
            let edge = (i - center).abs() * 32 / half;
            let light = 112 - depth / 2 - edge * 2 + i32::from(bayer(i, j)) / 2;
            let pixel = &mut row[i as usize];
            *pixel = match (*pixel, light) {
                (INDIGO_1, 84..) => RED_2,
                (INDIGO_1, 65..) => PINK_3,
                (INDIGO_1, 50..) => PINK_2,
                (INDIGO_1, 32..) => VIOLET_2,
                (VIOLET_3, 43..) => MAGENTA_2,
                (RED_1, 42..) => RED_2,
                (RED_2, 50..) => RED_3,
                _ => *pixel,
            };
        }
    }
}

fn wall(f: &mut Frame, y: i32, base: i32, post: i32) {
    let w = f.w();
    f.clear(INDIGO_1);
    let mut rng = Rng::new(1);
    for j in (y + 5..base).step_by(17) {
        for i in 0..w / 34 {
            if rng.range(0, 5) == 0 {
                let x = i * 34 + rng.range(0, 15);
                let width = rng.range(14, 32);
                f.rect(x, j, width, 15, VIOLET_2);
                f.rect(x + 1, j + 1, width - 1, 13, VIOLET_3);
            }
        }
    }
    for (x, dir) in [(post, 1), (w - post, -1), (7, 1), (w - 7, -1)] {
        for off in -6..=6 {
            f.line(
                x,
                y + 47 + off,
                x + dir * 45,
                y + off + 2,
                if off > 3 {
                    PINK_1
                } else if off == 3 {
                    RED_3
                } else {
                    RED_1
                },
            );
        }
        f.rect(x - 7, 0, 15, base, PINK_1);
        f.rect(x - 5, 0, 10, base, RED_1);
        f.rect(x + dir * 4, y, 2, base - y, RED_2);
        f.rect(x - 8, y + 42, 17, 5, PINK_1);
        f.rect(x - 7, y + 42, 15, 2, RED_3);
    }
    // A shadowed crossbeam leaves a quiet field behind the heading.
    f.rect(0, y - 13, w, 20, VIOLET_1);
    f.rect(0, y - 13, w, 14, PINK_1);
    f.rect(0, y - 12, w, 2, PINK_2);
    f.rect(0, y - 2, w, 2, RED_1);
    for _ in 0..w / 9 {
        let x = rng.range(0, w);
        let shade = if x < post || x > w - post {
            RED_2
        } else {
            RED_1
        };
        f.rect(x, rng.range(y - 10, y - 2), rng.range(4, 27), 1, shade);
    }
    f.rect(0, base - 10, w, 10, VIOLET_1);
    f.rect(0, base - 10, w, 1, VIOLET_4);
    f.rect(0, base - 2, w, 1, PINK_2);
}

fn floor(f: &mut Frame, l: Layout, base: i32, cx: i32, sway: i32) {
    let mut rng = Rng::new(88);
    let w = f.w();
    let mut y = base;
    let mut gap = 6;
    while y < f.h() {
        for j in y..y + gap {
            let width = 43;
            let col = if j == y {
                0
            } else if j == y + 1 {
                2
            } else {
                1
            };
            let row = f.row(j);
            for (i, pixel) in row.iter_mut().enumerate() {
                let offset = i as i32 - cx;
                let proj = offset * 100 / (100 + j - base);
                let board = (proj + width / 2).div_euclid(width);
                let edge = (proj + width / 2).rem_euclid(width) == 0;
                let dist = (offset - sway).abs() / 2
                    + (y - base - 12).abs() * 2
                    + board.rem_euclid(3) * 10;
                let ramp = match dist {
                    0..50 => [RED_2, ORANGE_3, GOLD_2],
                    50..90 => [RED_2, ORANGE_2, ORANGE_3],
                    90..126 => [PINK_1, RED_3, RED_6],
                    126..168 => [PINK_1, PINK_3, RED_3],
                    _ => [VIOLET_1, PINK_2, PINK_3],
                };
                let caster = offset * 100 / (100 + j - l.feet);
                let shadow = j > l.feet
                    && ((caster + cx - l.artist).abs() < 15
                        || (caster + cx - l.customer).abs() < 14
                        || !l.stacked && (caster.abs() - l.grid.w / 3 - 7).abs() < 7);
                *pixel = if shadow {
                    if j == y { VIOLET_1 } else { VIOLET_2 }
                } else {
                    ramp[if edge { 0 } else { col }]
                };
            }
        }
        for _ in 0..w / 13 {
            let x = rng.range(0, w);
            let line = rng.range(y + 2, y + gap);
            let c = f.get(x, y + 1);
            if c != 0 {
                f.rect(x, line, rng.range(2, 13), 1, c);
            }
        }
        y += gap;
        gap += 3;
    }
}

fn display(f: &mut Frame, cx: i32, y: i32, p: &Picture) {
    f.rect(cx - 10, y - 2, 21, 3, RED_1);
    f.rect(cx - 9, y - 3, 19, 2, GOLD_1);
    let bounds = p.bounds();
    for row in bounds.y..bounds.bottom() {
        for col in bounds.x..bounds.right() {
            let c = p.get(col, row);
            if c != 0 {
                f.set(
                    cx + col - bounds.x - bounds.w / 2,
                    y - 3 + row - bounds.bottom(),
                    c | GLOW,
                );
            }
        }
    }
}

fn lamp(f: &mut Frame, x: i32, y: i32, sway: i32, t: f32) {
    let tx = x + sway;
    let w = f.w();
    let heat = [
        GOLD_2, GOLD_1, ORANGE_3, ORANGE_2, RED_4, RED_3, RED_2, PINK_2,
    ];
    for j in (y - 44).max(0)..(y + 24).min(f.h()) {
        let row = f.row(j);
        for i in (tx - 35).max(0)..(tx + 36).min(w) {
            let radius = ((i - tx).pow(2) + (j - y + 10).pow(2)) as f32;
            let band = (radius.sqrt() + f32::from(bayer(i, j)) * 0.13) as usize / 4;
            if let Some(&c) = heat.get(band) {
                let pixel = &mut row[i as usize];
                if band < 6 || matches!(*pixel, INDIGO_1 | VIOLET_1 | PINK_1 | RED_1 | VIOLET_2) {
                    *pixel = c;
                }
            }
        }
    }
    for dx in [-1, 0, 1] {
        f.line(
            x + dx,
            -1,
            tx + dx,
            y - 27,
            if dx == 0 { ORANGE_2 } else { RED_1 },
        );
    }
    for j in (0..y - 28).step_by(6) {
        let u = x + sway * j / (y - 27).max(1);
        f.rect(u - 2, j, 5, 4, RED_1);
        f.rect(u - 1, j + 1, 3, 2, PINK_1);
        f.rect(u - 2, j, 4, 1, ORANGE_2);
        f.set(u - 2, j + 1, ORANGE_3);
    }
    f.draw(&art::LAMP, tx, y);
    f.lamp(tx, y - 8, 74, (235. + wave(t, 1.8) * 16.) as u8);
    f.beam(tx, y - 10, 1.57 - sway as f32 * 0.024, 0.61, 94, 132);
    let mut rng = Rng::new(271);
    for _ in 0..36 {
        let period = rng.range(4, 10) as f32;
        let phase = rng.unit() + t / period;
        let dx = rng.range(-51, 61) + (wave(phase, 1.) * 7.) as i32;
        let dy = (phase.fract() * 116.) as i32 - 17;
        if dx.abs() + dy.abs() / 3 < 58 && !(-13..12).contains(&dx) {
            f.set(
                tx + dx,
                y + dy,
                if wave(phase, 0.7) > 0.4 {
                    GOLD_3 | GLOW
                } else {
                    GOLD_1
                },
            );
        }
    }
}

fn dragon(f: &mut Frame, x: i32, y: i32, t: f32) {
    f.draw(&art::DRAGON, x, y);
    let phase = t.rem_euclid(13.7);
    let open = (wave(phase - 8., 3.).max(0.) * 4.) as i32;
    if (8.0..9.5).contains(&phase) && open > 0 {
        f.rect(x + 8, y - 18, 2, 2, ORANGE_3);
        f.rect(x + 8, y - 17, 3, 1, RED_1);
        f.rect(x + 7, y - 14, 7, open, PINK_1);
        f.rect(x + 8, y - 15 + open, 5, 1, RED_8);
        f.rect(x + 7, y - 14 + open, 7, 1, ORANGE_3);
        f.rect(x + 7, y - 13 + open, 6, 1, ORANGE_1);
        f.set(x + 12, y - 14, GOLD_3);
    }
}

fn spark(f: &mut Frame, x: i32, y: i32, t: f32, period: f32) {
    let r = (wave(t, period) * 15. - 12.).round() as i32;
    if r > 0 {
        f.line(x - r, y, x + r, y, GOLD_3 | GLOW);
        f.line(x, y - r, x, y + r, WHITE_2 | GLOW);
    }
}

// Brass square, two chisels and a little mallet hung on their pegs.
fn tools(f: &mut Frame, x: i32, y: i32) {
    f.rect(x, y + 1, 44, 8, PINK_1);
    f.rect(x, y, 44, 6, RED_2);
    f.rect(x + 1, y, 42, 1, ORANGE_2);
    for dx in [5, 14, 24, 36] {
        f.rect(x + dx - 2, y + 2, 5, 4, RED_1);
        f.rect(x + dx - 1, y + 1, 3, 3, ORANGE_3);
        f.set(x + dx - 1, y + 1, GOLD_2);
    }
    for (dx, len) in [(5, 12), (14, 17)] {
        let u = x + dx;
        f.rect(u - 1, y + 5, 4, len + 10, VIOLET_1);
        f.rect(u - 2, y + 4, 4, len, ORANGE_1);
        f.rect(u - 1, y + 4, 1, len - 2, ORANGE_2);
        f.rect(u - 2, y + len + 2, 4, 2, GOLD_1);
        f.rect(u - 1, y + len + 4, 3, 9, VIOLET_16);
        f.rect(u - 1, y + len + 4, 1, 8, VIOLET_19);
        f.rect(u - 1, y + len + 11, 3, 1, WHITE_1);
    }
    f.rect(x + 23, y + 5, 4, 25, ORANGE_1);
    f.rect(x + 24, y + 5, 1, 24, ORANGE_2);
    f.rect(x + 19, y + 8, 13, 7, VIOLET_1);
    f.rect(x + 18, y + 7, 13, 6, VIOLET_6);
    f.rect(x + 19, y + 7, 11, 1, MAGENTA_5);
    f.rect(x + 18, y + 8, 3, 5, VIOLET_16);
    for off in 0..3 {
        let c = [ORANGE_1, ORANGE_2, GOLD_2][off as usize];
        let u = x + 34 + off;
        f.line(u, y - 3 + off, u, y + 14 - off, c);
        f.line(u, y + 14 - off, x + 50 - off, y + 14 - off, c);
        f.line(u, y - 3 + off, x + 50 - off, y + 14 - off, c);
    }
}
