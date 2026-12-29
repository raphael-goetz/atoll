//! A wall of violet brick behind the carpenter's oak fittings.

use super::{Layout, art, window};
use crate::world::blocks::{self, Look};
use atoll_tide::{Frame, GLOW, Ink, Rng, ease::wave, ink::*};

const BRICK: &str = "vvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvv";
const PLANK: &str = "pppppppppppppppppppppppppppppppppppppppp";
const SHELVES: &[&str] = &[
    "V  l ", "_____", "l   l", "l   l", "l   l", "_____", "l  kl", "l___l", "lCkBl",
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

pub(super) fn draw(f: &mut Frame, l: Layout, t: f32) {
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
    if l.wide {
        let start = (l.frames.x / 16) * 16;
        blocks::build(f, SHELVES, start, ground, 16, &look);
        blocks::build(f, &["ML ", "V  ", "V  "], start, beam + 48, 16, &look);
        blocks::build(f, BENCH, (w / 16 - 4) * 16, ground, 16, &look);
        let toy = (start + 30).min(l.artist - 41).max(19);
        dragon(f, toy, ground - 32, t);
        cat(f, l.frames.right() - 21, l.frames.y, t);
        sparkle(f, start + 24, ground - 10, t);
        sparkle(f, start + 52, ground - 14, t + 2.);
        f.lamp(start + 42, ground - 65, 85, 115);
        f.lamp(w - 32, ground - 36, 53, 92);
    } else if !l.stacked {
        blocks::build(f, &["ML", "V "], 0, beam + 32, 16, &look);
        if l.artist >= 100 {
            blocks::build(f, SHELVES, 16, ground, 16, &look);
            dragon(f, 46, ground - 32, t);
        } else if w >= 180 {
            blocks::build(f, &[" k", "B_"], 0, ground - 48, 16, &look);
        }
    }
    window::draw(f, l, t);
    let large_lamp = l.wide && l.grid.x - l.frames.right() >= 48;
    let lamp_x = if large_lamp {
        l.grid.x - 32
    } else if l.wide {
        (l.grid.x - 6 + l.frames.right()) / 2
    } else if l.stacked {
        (l.grid.x / 2).max(10)
    } else {
        l.artist.max(10)
    };
    let lamp_y = if l.wide {
        beam + 39
    } else if l.stacked {
        l.grid.y - 37
    } else {
        (l.frames.bottom() + 16).min(ground - 52)
    };
    let drift = (wave(t, 4.7) * if large_lamp { 4. } else { 1.5 }).round() as i32;
    if lamp_y >= 14 {
        lamp(f, lamp_x, lamp_y, drift, t, large_lamp);
    }
    floor(f, l, &look, drift);
    f.lamp(w / 2 + drift, ground, 96, 125);
    f.lamp(l.artist, ground - l.head, 2 * l.head, 148);
    f.lamp(l.customer, ground - l.head, 2 * l.head, 155);
}

fn floor(f: &mut Frame, l: Layout, look: &Look, sway: i32) {
    let w = f.w();
    let ground = l.feet + 1;
    let columns = ((w + 15) / 16).min(PLANK.len() as i32) as usize;
    for y in (ground..f.h()).step_by(16) {
        blocks::build(f, &[&PLANK[..columns]], 0, y + 16, 16, look);
    }
    // The light falls in bands. Keep the plank grain and seams visible
    // inside the pool instead of covering them with a solid highlight.
    let center = l.grid.x + l.grid.w / 2 + sway * 2;
    let reach = l.grid.w / 2 + l.head;
    for y in ground..(ground + 24).min(f.h()) {
        let edge = reach + 2 * ((y - ground) / 4);
        let row = f.row(y);
        for x in (center - edge * 2).max(0)..(center + edge * 2).min(w) {
            let hot = (x - center).abs() < edge;
            let c = &mut row[x as usize];
            *c = match (*c, hot) {
                (PINK_1, true) => RED_2,
                (RED_1, true) => ORANGE_1,
                (RED_2, true) => ORANGE_2,
                (ORANGE_2, true) => GOLD_1,
                (PINK_1, false) => RED_1,
                (RED_1, false) => RED_2,
                (RED_2, false) => RED_3,
                (ORANGE_2, false) => ORANGE_3,
                (ink, _) => ink,
            };
        }
    }
    f.rect(0, ground, w, 1, ORANGE_3);
    f.rect(center - reach, ground, reach * 2, 1, GOLD_2);
    for foot in [l.grid.x + 12, l.grid.right() - 12] {
        shadow(f, foot, l.feet, 14);
    }
}

pub(super) fn shadow(f: &mut Frame, x: i32, feet: i32, width: i32) {
    let ground = feet + 1;
    for j in 0..(f.h() - ground).min(16) {
        let drift = (x - f.w() / 2) * j / 130;
        f.rect(
            x + drift - width / 2,
            ground + j,
            width,
            1,
            if j % 5 == 0 { PINK_1 } else { RED_1 },
        );
    }
}

fn lamp(f: &mut Frame, x: i32, y: i32, sway: i32, t: f32, big: bool) {
    let tx = x + sway;
    let r = if big { 9 } else { 6 };
    // Each face of the masonry has a warm counterpart. Light reaching the
    // wall reads even on the deep blue and purple bricks.
    let width = f.w();
    for row in (y - 3 * r).max(0)..(y + 7 * r).min(f.h()) {
        let reach = (3 * r + (row - y) / 4).max(1);
        let line = f.row(row);
        let center = tx + sway * (row - y) / 32;
        for i in (center - reach).max(0)..(center + reach).min(width) {
            let distance = (i - center).abs() + (row - y).abs() / 3;
            let pixel = &mut line[i as usize];
            *pixel = match *pixel {
                INDIGO_1 => VIOLET_1,
                VIOLET_1 => {
                    if distance < r * 3 {
                        PINK_1
                    } else {
                        VIOLET_1
                    }
                }
                INDIGO_3 => {
                    if distance < r * 3 {
                        PINK_2
                    } else {
                        VIOLET_2
                    }
                }
                VIOLET_2 => {
                    if distance < r * 3 {
                        PINK_3
                    } else {
                        VIOLET_4
                    }
                }
                c => c,
            };
        }
    }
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
    if big {
        for u in [tx - r + 4, tx + r - 5] {
            f.rect(u, y - r + 2, 1, 2 * r - 4, ORANGE_2);
        }
        f.rect(tx - 2, y + r, 4, 3, GOLD_2 | GLOW);
        f.rect(tx - 2, y + r + 3, 4, 1, RED_2);
    }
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

fn dragon(f: &mut Frame, x: i32, y: i32, t: f32) {
    // The wooden jaw catches briefly at the top of its travel.
    let phase = t.rem_euclid(13.7) - 8.;
    let open = match phase {
        0.0..0.18 | 1.24..1.42 => 1,
        0.18..0.39 | 1.08..1.24 => 2,
        0.39..1.08 => 3,
        _ => 0,
    };
    f.draw(art::TOY.at(open), x, y - 1);
    if (0.62..1.3).contains(&phase) {
        let age = phase - 0.62;
        let u = x + 17 + (age * 11.) as i32;
        let v = y - 14 - (age * 12.) as i32;
        let r = i32::from(age < 0.54);
        f.rect(u - r, v, r * 2 + 1, 1, GOLD_2 | GLOW);
        f.rect(u, v - r, 1, r * 2 + 1, WHITE_2 | GLOW);
    }
}

// The cat sleeps on the top rail. One ear flicks before the tail follows.
fn cat(f: &mut Frame, x: i32, y: i32, t: f32) {
    let flick = i32::from(wave(t, 6.3) > 0.88);
    let breath = i32::from(wave(t, 3.8) > 0.3);
    let tip = (wave(t + 0.9, 5.3) * 2.).round() as i32;
    for (dx, dy, w, h, c) in [
        (-12, -9 - breath, 19, 9 + breath, RED_1),
        (-12, -9 - breath, 18, 8 + breath, ORANGE_2),
        (-10, -9 - breath, 12, 2, ORANGE_3),
        (-8, -9 - breath, 2, 4, RED_3),
        (-4, -9 - breath, 2, 3, RED_3),
        (-15, -5, 9, 4, ORANGE_3),
        (-17, -8 + tip, 4, 7 - tip, ORANGE_2),
        (-17, -10 + tip, 4, 3, WOOD_6),
        (0, -11, 13, 11, RED_1),
        (0, -11, 12, 10, ORANGE_3),
        (0, -14 + flick, 4, 4, ORANGE_3),
        (9, -14, 4, 4, ORANGE_3),
        (1, -13 + flick, 2, 2, RED_6),
        (10, -13, 2, 2, RED_6),
        (4, -6, 6, 5, GOLD_3),
        (2, -6, 3, 1, MAGENTA_1),
        (9, -6, 3, 1, MAGENTA_1),
        (6, -5, 2, 1, RED_2),
        (1, -2, 4, 2, WOOD_6),
        (10, -2, 4, 2, WOOD_6),
    ] {
        f.rect(x + dx, y + dy, w, h, c);
    }
}

fn sparkle(f: &mut Frame, x: i32, y: i32, t: f32) {
    let r = (wave(t, 5.1) * 12. - 10.).round() as i32;
    if r > 0 {
        f.line(x - r, y, x + r, y, GOLD_3 | GLOW);
        f.line(x, y - r, x, y + r, WHITE_2 | GLOW);
    }
}
