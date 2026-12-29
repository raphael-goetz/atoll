//! A folded tournament ribbon. Only the side that scored flips over.

use super::{
    Arena, UPDATE,
    bot::team,
    grounds::TEAM,
    play::{Match, Prize},
    stage::Game,
    stones,
    view::View,
};
use atoll_tide::{Font, Frame, GLOW, Ink, ease, ink::*};

pub(super) fn score(f: &mut Frame, v: &View, arena: &Arena) {
    let m = &arena.play;
    let x = v.mid;
    if f.w() < 256 || f.h() < 145 {
        compact(f, v, arena);
        return;
    }
    let y = v.top + 6;
    for (side, colors) in TEAM.iter().enumerate() {
        let d = if side == 0 { -1 } else { 1 };
        let age = m
            .cheer
            .filter(|c| team(c.id) == side && c.kind != Prize::Flag)
            .map_or(120, |c| i32::from(c.age));
        let flap = if m.game == Game::Parkour {
            0
        } else {
            (7 - age).max(0)
        };
        ribbon(f, x, y, d, colors, flap);
        if flap < 3 && m.game != Game::Parkour {
            digits(f, x + 31 * d, y - 5, m.score[side], Font::Big);
        }
        if age < 24 {
            stones::spark(
                f,
                x + d * (41 + age / 2),
                y - 6 - age / 3,
                if age < 13 { 2 } else { 1 },
            );
        }
    }
    if m.game == Game::Parkour {
        record(f, x, y, m);
    }
    // A brass bezel with clipped corners and a pale highlight on its top edge.
    for i in -18_i32..=18 {
        let cut = (i.abs() - 14).max(0);
        f.rect(x + i, y - 10 + cut, 1, 24 - 2 * cut, INDIGO_1);
        f.rect(x + i, y - 11 + cut, 1, 24 - 2 * cut, ORANGE_1);
        f.rect(x + i, y - 11 + cut, 1, 23 - 2 * cut, GOLD_1 | GLOW);
        if i.abs() < 18 {
            f.rect(x + i, y - 10 + cut, 1, 21 - 2 * cut, INDIGO_1);
            f.rect(x + i, y - 9 + cut, 1, 19 - 2 * cut, INDIGO_3);
        }
        f.set(x + i, y - 11 + cut, GOLD_3 | GLOW);
    }
    let label = match m.game {
        Game::Capture => "FIRST TO",
        Game::Ring => "BEST OF",
        Game::Parkour => "RUNS",
    };
    letter(f, x, y - 7, label, GOLD_2 | GLOW);
    digits(f, x, y + 1, m.rule, Font::Small);
    for d in [-1, 1] {
        let u = x + 12 * d;
        f.rect(u - 1, y + 3, 3, 1, ORANGE_3);
        f.rect(u, y + 2, 1, 3, GOLD_2 | GLOW);
    }
    if arena.update > 0 {
        let t = f32::from(UPDATE - arena.update);
        let width =
            (ease::out_back(t / 18.) * ease::smooth(f32::from(arena.update) / 16.) * 28.) as i32;
        scroll(f, x, y + 15, width, "Updated");
    } else if m.stop > 0 && m.game != Game::Parkour {
        let text = match m.winner.map(team) {
            Some(0) => "Red wins",
            Some(_) => "Blue wins",
            None => "Draw",
        };
        let open = ease::out_back(f32::from(super::play::CELEBRATE - m.stop) / 15.);
        scroll(f, x, y + 15, (open * 27.) as i32, text);
    }
}

fn compact(f: &mut Frame, v: &View, arena: &Arena) {
    let m = &arena.play;
    let x = v.mid;
    let y = if m.game == Game::Parkour {
        f.h() - 21
    } else {
        (v.top / 2).max(3)
    };
    for (i, c) in [RED_5, INDIGO_3, INDIGO_3, BLUE_15].into_iter().enumerate() {
        let left = x - 32 + i as i32 * 16;
        f.rect(left, y, 16, 16, INDIGO_1);
        f.rect(left, y, 15, 14, c);
        f.rect(left, y, 15, 1, GOLD_2 | GLOW);
        f.rect(left, y + 13, 15, 1, VIOLET_4);
    }
    if m.game == Game::Parkour {
        letter(f, x - 17, y + 5, "RUNS", WHITE_2 | GLOW);
        digits(f, x + 4, y + 5, m.rule, Font::Small);
        digits(
            f,
            x + 23,
            y + 5,
            m.bots.iter().map(|b| b.runs).max().unwrap_or(0),
            Font::Small,
        );
    } else {
        let label = if m.game == Game::Capture { "TO" } else { "OF" };
        letter(f, x - 8, y + 5, label, GOLD_2 | GLOW);
        digits(f, x + 6, y + 5, m.rule, Font::Small);
        for (i, score) in m.score.iter().enumerate() {
            digits(f, x - 24 + i as i32 * 48, y + 5, *score, Font::Small);
        }
    }
    if arena.update > 0 {
        scroll(
            f,
            x,
            if m.game == Game::Parkour {
                y - 15
            } else {
                y + 17
            },
            24,
            "Updated",
        );
    }
}

fn ribbon(f: &mut Frame, x: i32, y: i32, d: i32, c: &[Ink; 4], flap: i32) {
    for i in 38..=57 {
        let u = x + i * d;
        let notch = (i - 50).max(0);
        let bottom = y + 13 - (i - 38) / 6;
        f.rect(u, bottom - 14, 1, 16, INDIGO_1);
        f.rect(u, bottom - 15, 1, 15, c[1]);
        f.set(u, bottom - 15, c[3]);
        f.set(u, bottom - 1, c[0]);
        if notch > 0 {
            // Swallow-tail cut at the end of the silk.
            f.rect(u, bottom - 7 - notch, 1, 2 * notch, c[0]);
        }
        if i <= 44 {
            f.rect(u, y + 5, 1, 9 - (i - 38) / 2, c[0]);
        }
    }
    for i in 14..=44 {
        let u = x + i * d;
        let top = y - 8 + flap;
        let height = 17 - 2 * flap;
        f.rect(u, top, 1, height + 2, INDIGO_1);
        f.rect(
            u,
            top,
            1,
            height,
            if i == 44 || i < 20 { c[1] } else { c[2] },
        );
        f.set(u, top + 1, c[3] | GLOW);
        f.set(u, top, GOLD_2 | GLOW);
        f.set(u, top + height - 1, c[0]);
        if flap == 0 && (i == 42 || i == 20) {
            f.set(u, top + 3, GOLD_3 | GLOW);
            f.set(u, top + 13, GOLD_1 | GLOW);
        }
    }
}

fn scroll(f: &mut Frame, x: i32, y: i32, width: i32, text: &str) {
    if width <= 1 {
        return;
    }
    f.rect(x - width, y, width * 2, 12, INDIGO_1);
    f.rect(x - width, y, width * 2, 1, GOLD_2 | GLOW);
    f.rect(x - width, y + 10, width * 2, 1, ORANGE_3);
    for u in [x - width, x + width] {
        f.rect(u - 2, y - 1, 4, 14, WOOD_2);
        f.rect(u - 1, y - 1, 2, 13, WOOD_5);
        f.rect(u - 2, y - 1, 4, 2, GOLD_2 | GLOW);
        f.rect(u - 2, y + 11, 4, 2, GOLD_1 | GLOW);
    }
    if width * 2 > Font::Small.width(text) + 5 {
        letter(f, x, y + 3, text, WHITE_2 | GLOW);
    }
}

fn letter(f: &mut Frame, x: i32, y: i32, text: &str, ink: Ink) {
    let left = x - Font::Small.width(text) / 2;
    f.text(Font::Small, left, y + 1, text, PINK_1);
    f.text(Font::Small, left, y, text, ink);
}

fn record(f: &mut Frame, x: i32, y: i32, m: &Match) {
    // Parkour has individual times, even though runners wear team colours.
    letter(f, x - 31, y - 2, "BEST", WHITE_2 | GLOW);
    if let Some((_, ticks)) = m.fastest() {
        let cs = (ticks * 100 + 30) / 60;
        let digit = |place| b'0' + ((cs / place) % 10_u32) as u8;
        let bytes = [
            digit(10000),
            digit(1000),
            digit(100),
            b'.',
            digit(10),
            digit(1),
            b's',
        ];
        let (start, end) = if cs < 1000 {
            (2, 7)
        } else if cs < 10000 {
            (1, 7)
        } else {
            (0, 6)
        };
        if let Ok(time) = std::str::from_utf8(&bytes[start..end]) {
            letter(f, x + 31, y - 2, time, WHITE_2 | GLOW);
        }
    } else {
        letter(f, x + 31, y - 2, "--.--", WHITE_2 | GLOW);
    }
}

fn digits(f: &mut Frame, x: i32, y: i32, value: i32, font: Font) {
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
        f.text(font, left, y, text, WHITE_2 | GLOW);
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
