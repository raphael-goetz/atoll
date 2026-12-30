//! A brass scoreboard, divided into blocks. A point rolls only the
//! scoring team's panel. The centre always shows the current rule.

use super::{
    Arena, UPDATE,
    bot::team,
    grounds::TEAM,
    play::{Match, Prize},
    stage::Game,
    stones,
    view::View,
};
use crate::world::blocks;
use atoll_tide::{Font, Frame, GLOW, Ink, ease, ink::*};

pub(super) fn score(f: &mut Frame, v: &View, arena: &Arena) {
    let m = &arena.play;
    let x = v.mid;
    let large = f.w() >= 264 && f.h() >= 145;
    let bottom = (m.game == Game::Parkour && !large)
        || (m.game == Game::Capture && (100..134).contains(&f.h()));
    let top = if bottom {
        f.h() - 21
    } else if large {
        v.top
    } else {
        (v.top / 2).max(3)
    };
    if m.game == Game::Parkour {
        race(f, x, top, large, m);
    } else {
        teams(f, x, top, large, m);
    }
    let y = if bottom && (m.game == Game::Capture || f.h() < 134) {
        5
    } else if bottom {
        top - 15
    } else {
        top + 18
    };
    if arena.update > 0 {
        let t = f32::from(UPDATE - arena.update);
        // In a small race card the banner opens inside the time panel.
        // This leaves the entire jump arc between the gate and the bell.
        let inset = bottom && m.game == Game::Parkour && f.h() < 134;
        let span = if inset { 20. } else { 28. };
        let width =
            (ease::out_back(t / 18.) * ease::smooth(f32::from(arena.update) / 16.) * span) as i32;
        scroll(
            f,
            if inset { x + 16 } else { x },
            if inset { top + 2 } else { y },
            width,
            if arena.trial.is_some() {
                "Updating"
            } else {
                "Updated"
            },
        );
    } else if m.stop > 0 && m.game != Game::Parkour && f.h() >= 100 {
        let text = match m.winner.map(team) {
            Some(0) => "Red wins",
            Some(_) => "Blue wins",
            None => "Draw",
        };
        let open = ease::out_back(f32::from(super::play::CELEBRATE - m.stop) / 15.);
        scroll(f, x, y, (open * 27.) as i32, text);
    }
}

fn teams(f: &mut Frame, x: i32, y: i32, large: bool, m: &Match) {
    let narrow = f.w() < 166;
    let half = if narrow { 16 } else { 24 };
    let width = if large { 32 } else { 16 };
    plate(f, x - half, y, half * 2);
    let label = match (m.game, narrow) {
        (Game::Capture, true) => "TO",
        (Game::Capture, false) if m.rule >= 100 => "TO",
        (Game::Capture, false) => "FIRST TO",
        (_, true) => "OF",
        _ => "BEST OF",
    };
    let label_width = Font::Small.width(label);
    let rule_width = if m.rule >= 100 {
        11
    } else if m.rule >= 10 {
        7
    } else {
        3
    };
    if m.stop > 0 && f.h() < 100 {
        let winner = match m.winner.map(team) {
            Some(0) => "RED",
            Some(_) => "BLUE",
            None => "DRAW",
        };
        letter(f, x, y + 5, winner, GOLD_2 | GLOW);
    } else {
        letter(f, x - (rule_width + 4) / 2, y + 5, label, GOLD_2 | GLOW);
        digits(f, x + (label_width + 4) / 2, y + 5, m.rule, Font::Small);
    }
    for (side, colors) in TEAM.iter().enumerate() {
        let d = if side == 0 { -1 } else { 1 };
        let age = m
            .cheer
            .filter(|c| team(c.id) == side && c.kind != Prize::Flag)
            .map_or(120, |c| i32::from(c.age));
        let flap = (7 - age).max(0);
        let cx = x + d * (half + width / 2);
        let left = cx - width / 2;
        let h = 16 - flap * 2;
        let top = y + flap;
        f.rect(left, top + 1, width, h, INDIGO_1);
        for u in (left..left + width).step_by(16) {
            f.rect(u, top, 16, h, colors[0]);
            f.rect(u, top, 15, h - 2, colors[1]);
            f.rect(u, top, 15, 1, colors[3] | GLOW);
            if h >= 6 {
                f.rect(u + 1, top + 1, 13, h - 4, colors[2]);
                f.rect(u + 1, top + h - 4, 13, 1, colors[1]);
            }
        }
        if flap <= 2 {
            if large {
                // Preserve both block edges but keep the mortar from
                // showing through the open counter of a score digit.
                f.rect(left + 3, top + 2, width - 6, h - 5, colors[2]);
            }
            let font = if large { Font::Big } else { Font::Small };
            digits(f, cx, y + (15 - font.height()) / 2, m.score[side], font);
        }
        if age < 22 {
            stones::spark(
                f,
                cx + d * (width / 2 + age / 4),
                y + 5 - age / 2,
                if age < 13 { 2 } else { 1 },
            );
        }
    }
}

fn plate(f: &mut Frame, left: i32, y: i32, w: i32) {
    f.rect(left, y + 1, w, 16, INDIGO_1);
    if let Some(gold) = blocks::tile('y', 16) {
        for u in (left..left + w).step_by(16) {
            f.draw(gold, u + 8, y + 15);
        }
    }
    f.rect(left + 1, y + 2, w - 2, 12, INDIGO_1);
    f.rect(left + 2, y + 3, w - 4, 10, INDIGO_3);
    for end in [left, left + w - 2] {
        f.rect(end, y + 1, 2, 2, GOLD_3 | GLOW);
        f.rect(end, y + 13, 2, 2, GOLD_1 | GLOW);
    }
}

fn race(f: &mut Frame, x: i32, y: i32, large: bool, m: &Match) {
    let half = if large { 56 } else { 40 };
    plate(f, x - half, y, 32);
    digits(f, x - half + 6, y + 5, m.rule, Font::Small);
    letter(
        f,
        x - half + 20,
        y + 5,
        if m.rule == 1 { "RUN" } else { "RUNS" },
        GOLD_2 | GLOW,
    );
    let left = x - half + 32;
    plate(f, left, y, half * 2 - 32);
    let cx = (left + x + half) / 2;
    letter(f, cx - 12, y + 5, "BEST", GOLD_2 | GLOW);
    record(f, cx + 10, y + 5, m);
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
            letter(f, x, y, time, WHITE_2 | GLOW);
        }
    } else {
        letter(f, x, y, "--.--", WHITE_2 | GLOW);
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

pub(super) fn bell(f: &mut Frame, x: i32, floor: i32, m: &Match) {
    let age = m.cheer.map_or(60, |c| i32::from(c.age));
    let y = floor - 16;
    f.rect(x + 10, floor - 31, 5, 31, PINK_1);
    f.rect(x + 11, floor - 30, 3, 30, WOOD_2);
    f.rect(x + 11, floor - 30, 1, 27, WOOD_4);
    f.rect(x + 9, floor - 4, 7, 4, WOOD_1);
    f.rect(x + 9, floor - 4, 7, 1, WOOD_4);
    f.rect(x - 6, floor - 32, 23, 5, WOOD_1);
    f.rect(x - 5, floor - 32, 20, 3, WOOD_3);
    f.rect(x - 6, floor - 32, 23, 1, WOOD_5);
    f.rect(x + 11, floor - 31, 2, 2, GOLD_2 | GLOW);
    let strike = (1. - age as f32 / 30.).max(0.);
    let bob = (ease::wave(age as f32, 9.) * strike * 4.).round() as i32;
    let x = x - bob / 2;
    f.rect(x - 1, y - 12, 3, 4, WOOD_3);
    f.rect(x - 3, y - 9, 7, 9, ORANGE_2);
    f.rect(x - 4, y - 7, 9, 8, GOLD_1 | GLOW);
    f.rect(x - 3, y - 7, 4, 7, GOLD_2 | GLOW);
    f.rect(x - 2, y - 7, 2, 4, WHITE_2 | GLOW);
    f.rect(x - 6, y, 13, 3, ORANGE_2);
    f.rect(x - 6, y, 13, 1, GOLD_3 | GLOW);
    f.rect(x + bob - 1, y + 3, 3, 3, GOLD_2 | GLOW);
    if strike > 0. {
        let reach = 7 + age / 4;
        for side in [-1, 1] {
            let u = x + side * reach;
            f.rect(u, y - 6, 2, 4, GOLD_3 | GLOW);
            if age < 13 {
                f.rect(u + side * 3, y - 8, 2, 8, GOLD_1 | GLOW);
            }
        }
    }
    f.lamp(x, y, 21, 165 + (strike * 90.) as u8);
}
