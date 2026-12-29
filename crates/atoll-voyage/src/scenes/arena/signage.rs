//! A two-colour tournament ribbon, with its rule in the centre.

use super::{Arena, UPDATE, grounds::TEAM, stage::Game, view::View};
use atoll_tide::{Font, Frame, GLOW, Ink, ease, ink::*};

pub(super) fn score(f: &mut Frame, v: &View, arena: &Arena) {
    let m = &arena.play;
    let x = v.mid - (v.exit * (v.mid + 60) as f32) as i32;
    let y = v.top + 6;
    let age = m.cheer.map_or(120, |c| i32::from(c.age));
    let flap = (7 - age).max(0);
    for (side, colors) in TEAM.iter().enumerate() {
        let d = if side == 0 { -1 } else { 1 };
        for i in 12..=48 {
            let u = x + i * d;
            let fold = if i > 38 { 4 } else { 0 };
            let notch = (i - 42).max(0);
            let top = y - 8 + fold + notch + flap;
            let bottom = y + 8 + fold - notch - flap;
            f.rect(
                u,
                top,
                1,
                bottom - top + 1,
                colors[if i > 38 { 1 } else { 2 }],
            );
            f.set(u, top, GOLD_2 | GLOW);
            f.set(u, bottom, colors[0]);
            f.set(u, bottom + 1, INDIGO_1);
            if i == 38 {
                f.rect(u, top, 1, bottom - top, colors[0]);
            }
        }
        let count = match m.game {
            Game::Parkour => m.bots[side * 4..side * 4 + 4].iter().map(|b| b.runs).sum(),
            _ => m.score[side],
        };
        if flap < 3 {
            digits(f, x + 25 * d, y - 4, count, Font::Big, WHITE_2 | GLOW);
        }
    }
    for i in -13_i32..=13 {
        let extra = (i.abs() - 9).max(0);
        f.rect(x + i, y - 10 + extra, 1, 24 - 2 * extra, INDIGO_1);
        f.rect(x + i, y - 11 + extra, 1, 23 - 2 * extra, GOLD_1 | GLOW);
        f.rect(x + i, y - 10 + extra, 1, 21 - 2 * extra, PINK_1);
        f.set(x + i, y - 11 + extra, GOLD_3 | GLOW);
    }
    let label = match m.game {
        Game::Capture => "FIRST",
        Game::Ring => "BEST",
        Game::Parkour => "RUNS",
    };
    let w = Font::Small.width(label);
    f.text(Font::Small, x - w / 2, y - 7, label, GOLD_2 | GLOW);
    digits(f, x, y + 1, m.rule, Font::Small, WHITE_2 | GLOW);
    if arena.update > 0 {
        let t = f32::from(UPDATE - arena.update);
        let width =
            (ease::out_back(t / 18.) * ease::smooth(f32::from(arena.update) / 16.) * 29.) as i32;
        let y = y + 15;
        f.rect(x - width, y, width * 2, 12, INDIGO_1);
        f.rect(x - width, y, width * 2, 1, GOLD_2 | GLOW);
        for u in [x - width, x + width] {
            f.rect(u - 1, y - 1, 3, 14, WOOD_5);
        }
        if width > 22 {
            let text = "Updated";
            f.text(
                Font::Small,
                x - Font::Small.width(text) / 2,
                y + 3,
                text,
                WHITE_2 | GLOW,
            );
        }
    }
}

/// Values on the ribbon are bounded by the largest target (100).
fn digits(f: &mut Frame, x: i32, y: i32, value: i32, font: Font, color: Ink) {
    let n = value.clamp(0, 100) as u8;
    let bytes = [b'0' + n / 100, b'0' + n / 10 % 10, b'0' + n % 10];
    let start = if n >= 100 {
        0
    } else if n >= 10 {
        1
    } else {
        2
    };
    if let Ok(text) = std::str::from_utf8(&bytes[start..]) {
        let left = x - font.width(text) / 2;
        f.text(font, left, y + 1, text, PINK_1);
        f.text(font, left, y, text, color);
    }
}

pub(super) fn bell(f: &mut Frame, x: i32, y: i32, t: f32) {
    let bob = (ease::wave(t, 1.6) * 2.) as i32;
    f.rect(x - 1, y - 12, 3, 4, WOOD_3);
    f.rect(x - 3, y - 9, 7, 9, ORANGE_2);
    f.rect(x - 4, y - 7, 9, 8, GOLD_1 | GLOW);
    f.rect(x - 3, y - 7, 4, 7, GOLD_2 | GLOW);
    f.rect(x - 2, y - 7, 2, 4, WHITE_2 | GLOW);
    f.rect(x - 6, y, 13, 3, ORANGE_2);
    f.rect(x - 6, y, 13, 1, GOLD_3 | GLOW);
    f.rect(x + bob - 1, y + 3, 3, 3, GOLD_2 | GLOW);
    f.lamp(x, y, 21, 195);
}
