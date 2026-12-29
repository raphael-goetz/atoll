//! Runners, their props, landing dust and spray.

use crate::{
    art::arena::*,
    world::{blocks, fx},
};
use atoll_tide::{Frame, GLOW, How, Rect, Rng, Strip, ease, ink::*};

use super::{
    Arena,
    bot::{Bot, CLIMB, Motion, RECOVERY, SPLASH, team},
    grounds::{self, TEAM},
    play::{Cheer, Prize},
    stage::{Game, WATER},
    view::View,
};

const RUNNERS: [&Strip; 8] = [
    &RUNNER0, &RUNNER1, &RUNNER2, &RUNNER3, &RUNNER4, &RUNNER5, &RUNNER6, &RUNNER7,
];
// The stage footlights catch the team jerseys even in the middle of a jump.
const KIT: [u8; 256] = {
    let mut swap = [0; 256];
    let mut i = 1;
    while i < 256 {
        swap[i] = i as u8 | GLOW;
        i += 1;
    }
    swap
};

pub(super) fn draw(f: &mut Frame, v: &View, arena: &Arena) {
    if arena.play.game != Game::Ring && arena.change.is_none() {
        for (id, b) in arena.play.bots.iter().enumerate() {
            let reach = match b.motion {
                Motion::Wet(ticks) => ease::span(f32::from(RECOVERY - ticks), 9., 24.),
                _ if b.wet > 43 => ease::span(f32::from(b.wet), 43., 58.),
                _ => continue,
            };
            if reach > 0. {
                ladder(f, v, b.return_point(arena.play.game, id), reach);
            }
        }
    }
    // Paint the flag carrier last so a scrum never hides the story.
    for carrying in [false, true] {
        for (id, b) in arena.play.bots.iter().enumerate() {
            if b.flag == carrying {
                draw_bot(f, v, arena, id, *b);
            }
        }
    }
    if let Some(cheer) = arena.play.cheer {
        confetti(f, v, cheer);
    }
}

fn ladder(f: &mut Frame, v: &View, point: (f32, f32), reach: f32) {
    let Some(rung) = blocks::tile('h', 16) else {
        return;
    };
    let x = v.x(point.0);
    let y = v.y(point.1);
    let length = ((v.y(WATER) - y - 6) as f32 * reach).round() as i32;
    let how = How {
        clip: Some(Rect::new(x - 8, y, 16, length)),
        ..How::default()
    };
    for offset in (0..length).step_by(16) {
        f.draw_with(rung, x, y + offset + 15, &how);
    }
}

fn draw_bot(f: &mut Frame, v: &View, arena: &Arena, id: usize, bot: Bot) {
    let m = &arena.play;
    let (u, h) = arena.feet(id);
    let mut x = v.x(u);
    let mut y = v.y(h) - 1;
    let d = if bot.face > 0.0 { 1 } else { -1 };
    let mut clip = None;
    let time = v.clock + id as f32 * 0.49;
    let finished = m.game == Game::Parkour && bot.runs >= m.rule;
    if finished && !m.won(id) && arena.change.is_none() {
        return;
    }
    let pose = if arena.change.is_some() {
        12
    } else if bot.motion == Motion::Out {
        return;
    } else if let Motion::Wet(ticks) = bot.motion {
        clip = Some(Rect::new(0, 0, f.w(), v.y(WATER) - 4));
        if ticks >= CLIMB {
            let age = f32::from(RECOVERY - ticks) / f32::from(SPLASH);
            splash(f, x, y, age);
            let dive = (ease::span(age, 0.65, 1.) * 13.) as i32;
            y += 6 + dive + (ease::wave(time, 0.58) * 2.) as i32;
        } else {
            let rise = i32::from(CLIMB - ticks);
            y += (16 - rise * 4).max(0);
            x -= d * (i32::from(ticks) / 5);
            if rise < 9 {
                for side in [-1, 1] {
                    f.rect(
                        x + side * (4 + rise),
                        v.y(WATER) - 5 - rise,
                        2,
                        2,
                        SKY_9 | GLOW,
                    );
                }
            }
        }
        14 + (ticks as usize / 5) % 2
    } else if m.won(id) && bot.motion == Motion::Ground {
        y -= (ease::wave(time, 0.52).abs() * 10.) as i32;
        11
    } else if m.plank.is_some_and(|p| p.actor == id && p.age < 8) {
        8
    } else if bot.bump > 15 {
        13
    } else if bot.motion == Motion::Air {
        if bot.vy > 0. { 8 } else { 9 }
    } else if bot.squash > 0 {
        10
    } else if bot.vx.abs() > 2. {
        ((bot.stride / 5.) as usize + id) % 6
    } else if (time * 12.) as i32 % 53 < 2 {
        7
    } else {
        6
    };
    if bot.motion == Motion::Ground && arena.change.is_none() {
        f.rect(x - 5, v.y(h), 11, 1, VIOLET_4);
        if pose < 6 || pose == 10 {
            let phase = (time * 3.1).fract();
            let behind = x - d * (6 + (phase * 7.) as i32);
            f.rect(behind, y - (phase * 3.) as i32, 3, 2, VIOLET_19);
            f.rect(behind - d * 5, y - 1, 2, 1, WHITE_1);
        }
    }
    if bot.wet > 0 {
        for i in 0..4 {
            let dy = i32::from(60 - bot.wet + i * 6) % 20;
            f.rect(x + i32::from(i) * 3 - 5, y - 11 + dy, 1, 2, SKY_10 | GLOW);
        }
    }
    f.draw_with(
        RUNNERS[id].at(pose),
        x,
        y,
        &How {
            flip: d < 0,
            clip,
            swap: Some(&KIT),
            ..How::default()
        },
    );
    if bot.flag && arena.change.is_none() {
        let top = x + d * 7;
        let pole = if f.h() < 100 { 30 } else { 37 };
        f.rect(top, y - pole, 2, pole - 3, PINK_1);
        f.rect(top + 1, y - pole, 1, pole - 4, WOOD_3);
        grounds::pennant(f, top, y - pole + 1, -d, 1 - team(id), v.clock);
        f.rect(top - 1, y - pole - 2, 4, 3, GOLD_1 | GLOW);
        f.rect(top - 1, y - pole - 2, 2, 2, GOLD_3 | GLOW);
    }
    if bot.bump > 30 {
        let reach = 39 - i32::from(bot.bump);
        for sign in [-1, 1] {
            f.rect(x + sign * (reach + 3), y - 16 - reach, 3, 1, GOLD_2 | GLOW);
        }
    }
}

fn splash(f: &mut Frame, x: i32, y: i32, age: f32) {
    fx::ring(f, x, y, 23, age, SKY_10 | GLOW);
    for i in -5_i32..=5 {
        let lift = (i.abs() * 11) % 13 + 8;
        let dy = (4. * age * (1. - age) * lift as f32) as i32;
        let dx = (i as f32 * age * 4.) as i32;
        f.rect(
            x + dx,
            y - dy,
            2,
            3,
            if i % 2 == 0 { WHITE_3 } else { SKY_9 },
        );
    }
}

fn confetti(f: &mut Frame, v: &View, c: Cheer) {
    if c.age > 86 {
        return;
    }
    let big = matches!(c.kind, Prize::Round | Prize::Flag);
    let mut rng = Rng::new(91 + c.id as u32);
    let colors = [TEAM[team(c.id)][3], GOLD_2, RED_8, SKY_10, WHITE_2, LEAF_7];
    for i in 0..if big { 46 } else { 11 } {
        let age = f32::from(c.age) / if big { 78. } else { 43. };
        let t = age * (0.75 + rng.unit() * 0.5);
        if t >= 1. {
            continue;
        }
        let x = v.x(c.x) + ((rng.unit() - 0.5) * t * if big { 160. } else { 65. }) as i32;
        let lift = if big { 32. } else { 12. } + rng.unit() * 32.;
        let y = v.y(c.y) - (15. + 4. * lift * t * (1. - t) - 20. * t) as i32;
        let w = 1 + ((t * 8.) as i32 + i as i32) % 2;
        f.rect(x, y, w, 3 - w, colors[i % colors.len()] | GLOW);
    }
}
