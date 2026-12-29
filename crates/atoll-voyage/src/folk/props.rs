//! Little islands of animation on transparent cards.

use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{out_bounce, wave},
    ink::*,
};

use crate::art::folk as art;

pub(super) fn card(frame: &mut Frame, name: &str, time: f32, look: Option<(i32, i32)>, tap: bool) {
    // Pointer coordinates can be outside the card, including on adjacent panels.
    let reach = look.map_or(0, |(x, _)| {
        let centre = frame.w() / 2;
        (x.saturating_sub(centre) / 10).clamp(-3, 3)
    });
    match name {
        "lantern" => lantern(frame, time, reach, tap),
        "chest" => chest(frame, time, reach, tap),
        "tree" => tree(frame, time, reach, tap),
        "portal" => portal(frame, time, reach, tap),
        _ => {}
    }
}

fn glint(f: &mut Frame, x: i32, y: i32, r: i32, tint: Ink) {
    f.rect(x - r, y, 2 * r + 1, 1, tint | GLOW);
    f.rect(x, y - r, 1, 2 * r + 1, tint | GLOW);
    if r >= 3 {
        f.rect(x - 1, y - 1, 3, 3, WHITE_3 | GLOW);
    }
    f.set(x, y, WHITE_2 | GLOW);
}

fn lantern(f: &mut Frame, t: f32, reach: i32, tap: bool) {
    let arc = if tap { 7.0 } else { 4.0 };
    let dx = reach + (arc * wave(t, 3.2)).round() as i32;
    let x = 30 + dx;
    let y = 74 - dx * dx / 48;
    for i in 0..5 {
        let cx = 30 + dx * i / 5;
        let cy = i * 6 - 4;
        if i % 2 == 0 {
            f.rect(cx - 3, cy, 6, 9, VIOLET_1);
            f.rect(cx - 2, cy + 1, 4, 7, INDIGO_11);
            f.rect(cx - 1, cy + 2, 2, 5, 0);
            f.rect(cx - 2, cy + 1, 1, 5, VIOLET_17);
        } else {
            f.rect(cx - 1, cy, 3, 9, VIOLET_1);
            f.rect(cx, cy + 1, 1, 7, VIOLET_17);
        }
    }
    f.draw(&art::PROP_LAMP, x, y);
    let heat = wave(t, 0.63) + wave(t, 0.37) * 0.5;
    let flame = 7 + (heat * 1.5).round() as i32 + if tap { 3 } else { 0 };
    f.rect(x - 4, y - 16 - flame, 4, flame, WHITE_2 | GLOW);
    f.rect(
        x - 3 + heat.round() as i32,
        y - 18 - flame,
        2,
        4,
        WHITE_2 | GLOW,
    );
    f.lamp(x - 2, y - 20, 26, (182.0 + heat * 27.0) as u8);
    for i in 0..if tap { 10 } else { 3 } {
        let p = (t * 0.63 + i as f32 * 0.37).rem_euclid(1.0);
        let side = if i % 2 == 0 { 1 } else { -1 };
        let sx = x + side * (19 + (wave(p, 0.9) * 3.0).round() as i32);
        let sy = y - 14 - (p * 45.0) as i32;
        glint(f, sx, sy, if tap && i % 3 == 0 { 3 } else { 1 }, GOLD_2);
    }
}

fn chest(f: &mut Frame, t: f32, reach: i32, tap: bool) {
    // The front lip shortens as the back of the lid swings into view.
    let distance = (t + 5.0).rem_euclid(10.0) - 5.0;
    let step = if tap {
        3
    } else {
        ((1.38 - distance.abs()) * 10.0).clamp(0.0, 3.0) as usize
    };
    let lift = [0, 5, 11, 15][step];
    f.draw(&art::PROP_LOOT, 40, 48);
    f.draw(art::PROP_LID.at(step), 40, 48 - lift);
    f.draw(&art::PROP_CHEST, 40, 75);
    if lift == 0 {
        if reach != 0 || wave(t, 2.8) > 0.8 {
            glint(f, 33 + reach, 53, 2, GOLD_3);
        }
        return;
    }
    f.lamp(35, 40, 25, 13 * lift as u8);
    glint(f, 31, 37, 3, SKY_10);
    for i in 0..if tap { 16 } else { 7 } {
        let p = (t * 0.81 + i as f32 * 0.16).rem_euclid(1.0);
        let x = 40 + reach + (i * 13 % 47 - 23) * (22 + (p * 10.0) as i32) / 22;
        let y = 39 - (p * 37.0) as i32;
        if i % 3 == 0 {
            glint(f, x, y, if p < 0.7 { 3 } else { 1 }, GOLD_2);
        } else {
            let size = if p > 0.8 { 2 } else { 3 };
            f.rect(x, y, size, size, GOLD_1 | GLOW);
            f.rect(x, y, size - 1, size - 1, GOLD_3 | GLOW);
        }
    }
}

fn tree(f: &mut Frame, t: f32, reach: i32, tap: bool) {
    let shake = if tap {
        (wave(t, 0.21) * 2.0).round() as i32
    } else {
        0
    };
    f.draw(&art::PROP_TREE, 48 + shake, 103);
    let drop = if tap { t.rem_euclid(0.62) / 0.62 } else { 0.0 };
    let x = 59 + shake + (drop * 8.0) as i32;
    f.draw(&art::PROP_APPLE, x, 57 + (out_bounce(drop) * 30.0) as i32);
    for i in 0..if tap { 9 } else { 3 } {
        let p = (t * 0.24 + i as f32 * 0.31).rem_euclid(1.0);
        let wind = wave(p, 0.58);
        let start = [18, 75, 38, 55][i % 4];
        let x = start + (wind * 7.0) as i32 + reach;
        let y = 38 + (p * 61.0) as i32;
        let size = 2 + (wind.abs() * 3.0) as i32;
        f.rect(x, y, size, 3, LEAF_3);
        f.rect(x, y, size - 1, 2, LEAF_7);
        f.rect(x + size - 1, y + 2, 2, 2, LEAF_1);
    }
}

fn portal(f: &mut Frame, t: f32, reach: i32, tap: bool) {
    let shades = if tap {
        [
            INDIGO_1, INDIGO_7, VIOLET_14, VIOLET_12, VIOLET_18, VIOLET_19, WHITE_1, WHITE_3,
        ]
    } else {
        [
            BLUE_5, BLUE_5, BLUE_13, BLUE_15, BLUE_15, BLUE_19, SKY_9, SKY_9,
        ]
    };
    let phase = (t.rem_euclid(2.0) * 16.0) as i32;
    for j in 0..31 {
        for i in 0..20 {
            let dx: i32 = (i * 2 - 19 - reach) * 3;
            let dy: i32 = (j * 2 - 30) * 2;
            let radius = dx.abs().max(dy.abs()).max(1);
            // One turn is 32 units. Walk the perimeter of a square instead of
            // tracing a circle, so all four sides of the spiral have flat runs.
            let turn = if dx == radius {
                4 * dy / radius
            } else if dx == -radius {
                16 - 4 * dy / radius
            } else if dy == radius {
                8 - 4 * dx / radius
            } else {
                24 + 4 * dx / radius
            };
            let band = (radius + turn - phase).rem_euclid(32) as usize / 4;
            let ink = if radius <= 7 {
                WHITE_3
            } else if radius >= 54 {
                shades[0]
            } else {
                shades[band]
            };
            f.rect(28 + i * 2, 21 + j * 2, 2, 2, ink | GLOW);
        }
    }
    f.draw(&art::PROP_GATE, 48, 99);
    for i in 0..6 {
        let y = 80 - (phase * 2 + i * 17) % 60;
        glint(f, 32 + i * 13 % 32, y, i % 3, SKY_10);
    }
    glint(f, 46, 12, 2 + i32::from(wave(t, 1.6) > 0.6), SKY_10);
    f.lamp(48 + reach, 51, 35, 140);
}
