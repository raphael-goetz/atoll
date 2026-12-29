//! A wall of violet brick behind the carpenter's oak fittings.

use super::{Layout, Picture, window};
use crate::world::blocks::{self, Look};
use atoll_tide::{Frame, GLOW, Ink, Rng, ease::wave, ink::*};

const BRICK: &str = "vvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvv";
const PLANK: &str = "pppppppppppppppppppppppppppppppppppppppp";
const SHELVES: &[&str] = &[
    "MLLL  ", "V__l_ ", "V   l ", "    l ", "    l ", "_____ ", "k  kl ", "l___l ", "lCkBl ",
];
const BENCH: &[&str] = &["   *", "  kB", "____", "l  l"];

static FINISH: [Ink; 256] = {
    let mut swap = [0; 256];
    let mut i = 0;
    while i < 256 {
        swap[i] = i as u8;
        i += 1;
    }
    swap[VIOLET_5 as usize] = INDIGO_1;
    swap[VIOLET_9 as usize] = VIOLET_1;
    swap[VIOLET_15 as usize] = INDIGO_3;
    swap[VIOLET_19 as usize] = VIOLET_2;
    swap[WOOD_1 as usize] = PINK_1;
    swap[WOOD_2 as usize] = RED_1;
    swap[WOOD_3 as usize] = RED_2;
    swap[WOOD_5 as usize] = ORANGE_2;
    swap
};

pub(super) fn draw(f: &mut Frame, l: Layout, t: f32, keepsake: &Picture) {
    let look = Look {
        time: t,
        swap: Some(&FINISH),
        ..Look::default()
    };
    let w = f.w();
    let ground = l.feet + 1;
    f.clear(INDIGO_1);
    let columns = ((w + 15) / 16).min(BRICK.len() as i32) as usize;
    let wall = [&BRICK[..columns]; 29];
    blocks::build(f, &wall, 0, ground, 16, &look);
    let beam = ground.rem_euclid(16);
    blocks::build(f, &[&PLANK[..columns]], 0, beam + 16, 16, &look);
    f.rect(0, beam + 16, w, 2, VIOLET_1);
    let upright = ["l"; 29];
    for x in [0, (columns as i32 - 1) * 16] {
        blocks::build(f, &upright, x, ground, 16, &look);
    }
    for y in (ground..f.h()).step_by(16) {
        blocks::build(f, &[&PLANK[..columns]], 0, y + 16, 16, &look);
    }
    f.rect(0, ground, w, 1, ORANGE_3);
    if l.wide {
        let start = (l.frames.x / 16) * 16;
        blocks::build(f, SHELVES, start, ground, 16, &look);
        blocks::build(f, &["MMLL", "V  V", "V   "], start, beam + 48, 16, &look);
        blocks::build(f, BENCH, (w / 16 - 4) * 16, ground, 16, &look);
        dragon(f, start + 31, ground - 32, t);
        sparkle(f, start + 24, ground - 10, t);
        sparkle(f, start + 52, ground - 14, t + 2.);
        f.lamp(start + 42, ground - 65, 85, 91);
    } else if !l.stacked {
        let base = if w >= 180 { ground - 48 } else { ground - 32 };
        blocks::build(f, &["ML", "V "], 0, beam + 32, 16, &look);
        if w >= 180 {
            blocks::build(f, &[" k", "B_"], 0, base, 16, &look);
        }
    }
    window::draw(f, l, t);
    if *keepsake != Picture::EMPTY {
        let (x, y) = if l.wide {
            ((w / 16 - 2) * 16 - 5, ground - 33)
        } else if l.stacked {
            (w / 2, ground - 33)
        } else {
            (w - 15, ground - l.head * 2 - 5)
        };
        shelf(f, x, y, keepsake);
    }
    let lamp_x = if l.wide {
        l.grid.x - 32
    } else {
        (l.grid.x / 2).max(10)
    };
    let lamp_y = if l.wide {
        beam + 39
    } else if l.stacked {
        l.grid.y - 37
    } else {
        (l.frames.bottom() + 16).min(ground - 52)
    };
    let drift = (wave(t, 4.7) * if l.wide { 4. } else { 1.5 }).round() as i32;
    if lamp_y >= 14 {
        lamp(f, lamp_x, lamp_y, drift, t, l.wide);
    }
    f.lamp(w / 2 + drift, ground, 96, 125);
    f.lamp(l.artist, ground - l.head, 2 * l.head, 148);
    f.lamp(l.customer, ground - l.head, 2 * l.head, 155);
}

fn lamp(f: &mut Frame, x: i32, y: i32, sway: i32, t: f32, big: bool) {
    let tx = x + sway;
    let r = if big { 9 } else { 6 };
    for j in (0..y - r).step_by(4) {
        let k = x + sway * j / (y - r);
        f.rect(k - 1, j, 3, 5, PINK_1);
        f.rect(k - 1, j, 2, 2, ORANGE_1);
        f.set(k - 1, j, ORANGE_3);
    }
    for (n, c) in [(r + 6, PINK_2), (r + 3, RED_3), (r + 1, ORANGE_2)] {
        f.rect(tx - n, y - n, 2 * n, 2 * n, c);
    }
    f.rect(tx - r, y - r, 2 * r, 2 * r, PINK_1);
    f.rect(tx - r + 2, y - r + 2, 2 * r - 4, 2 * r - 4, ORANGE_3);
    f.rect(tx - r + 3, y - r + 3, 2 * r - 6, 2 * r - 6, GOLD_2 | GLOW);
    f.rect(tx - r / 2, y - r / 2, r, r, WHITE_2 | GLOW);
    for j in [y - r, y + r - 2] {
        f.rect(tx - r - 1, j, 2 * r + 2, 3, RED_1);
        f.rect(tx - r, j, 2 * r, 1, ORANGE_2);
        f.rect(tx - r + 2, j, 3, 1, GOLD_2);
    }
    f.rect(tx - 3, y - r - 3, 6, 3, RED_2);
    f.rect(tx - 2, y - r - 3, 3, 1, ORANGE_3);
    f.lamp(tx, y, r * 8, (231. + wave(t, 1.9) * 15.) as u8);
    f.beam(tx, y, 1.57 - sway as f32 * 0.03, 0.44, 99, 124);
    let mut rng = Rng::new(77);
    for _ in 0..15 {
        let phase = rng.unit() + t / rng.range(4, 9) as f32;
        let dx = rng.range(-2 * r, 2 * r) + (wave(phase, 1.) * 4.) as i32;
        let dy = (phase.fract() * 63.) as i32;
        if dy > r + 6 {
            f.set(
                tx + dx,
                y + dy,
                if wave(phase, 0.75) > 0.4 {
                    GOLD_2 | GLOW
                } else {
                    ORANGE_2
                },
            );
        }
    }
}

fn shelf(f: &mut Frame, cx: i32, y: i32, p: &Picture) {
    f.rect(cx - 10, y - 2, 21, 3, RED_1);
    f.rect(cx - 9, y - 3, 19, 2, GOLD_1);
    let b = p.bounds();
    for row in b.y..b.bottom() {
        for col in b.x..b.right() {
            let c = p.get(col, row);
            if c != 0 {
                f.set(cx + col - b.x - b.w / 2, y - 3 + row - b.bottom(), c | GLOW);
            }
        }
    }
}

fn dragon(f: &mut Frame, x: i32, y: i32, t: f32) {
    let phase = t.rem_euclid(13.7);
    let gap = if (8.0..9.5).contains(&phase) {
        (wave(phase - 8., 3.).max(0.) * 4.) as i32
    } else {
        0
    };
    for (dx, dy, w, h, c) in [
        (-11, -8, 17, 8, RED_1),
        (-10, -8, 14, 6, ORANGE_2),
        (-13, -12, 9, 7, ORANGE_1),
        (-13, -12, 8, 2, GOLD_1),
        (-4, -10, 8, 5, ORANGE_3),
        (1, -14, 5, 12, ORANGE_2),
        (0, -17 - gap, 13, 7, ORANGE_1),
        (0, -17 - gap, 12, 6, ORANGE_3),
        (2, -20 - gap, 2, 4, GOLD_2),
        (5, -20 - gap, 2, 4, GOLD_1),
        (7, -15 - gap, 2, 2, BLUE_1),
        (11, -14 - gap, 1, 1, RED_2),
        (5, -10 - gap, 7, gap, PINK_1),
        (5, -10, 7, 2, ORANGE_3),
        (-9, -2, 5, 2, ORANGE_3),
        (2, -2, 5, 2, ORANGE_3),
    ] {
        f.rect(x + dx, y + dy, w, h, c);
    }
    if gap > 1 {
        f.rect(x + 7, y - 15 - gap, 2, 1, ORANGE_3);
        f.rect(x + 7, y - 11, 4, 1, RED_8);
    }
}

fn sparkle(f: &mut Frame, x: i32, y: i32, t: f32) {
    let r = (wave(t, 5.1) * 12. - 10.).round() as i32;
    if r > 0 {
        f.line(x - r, y, x + r, y, GOLD_3 | GLOW);
        f.line(x, y - r, x, y + r, WHITE_2 | GLOW);
    }
}
