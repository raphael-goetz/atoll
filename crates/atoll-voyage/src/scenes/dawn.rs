//! The harbour on the morning after the voyage.
mod friends;

use super::title::{
    self,
    camera::{View, mix},
};
use crate::{
    Scene,
    art::dawn,
    folk::{self, Bird},
};
use atoll_tide::{
    Frame, GLOW,
    ease::{smooth, span, wave},
    ink::*,
};

/// Return to the same ring, now seen from the grassy bluff.
pub fn new() -> Box<dyn Scene> {
    title::harbour(true)
}

pub(super) fn distance(f: &mut Frame, v: &View) {
    for (i, s) in [&dawn::DISTANT, &dawn::HAMLETS, &dawn::INLET]
        .into_iter()
        .enumerate()
    {
        let y = v.horizon + v.h * (i as i32 * 4 + 1) / 100;
        let x = v.w / 2 + v.drift.0 / 5 + [25, 0, -13][i];
        for u in [x - s.w(), x, x + s.w()] {
            f.draw(s, u, y);
        }
    }
    for i in 0..16 {
        let x = (i * 89 + (v.t * 2.7) as i32).rem_euclid(v.w + 94) - 70;
        let y = v.horizon + 3 + (i * 11) % (v.h / 8);
        f.rect(x, y, 18 + i * 9 % 42, 1, PINK_11);
    }
    for i in 0..2 {
        let x = v.w - 37 + i * 21;
        let y = v.horizon - 45 + i * 13;
        let sway = (wave(v.t + 0.4 * i as f32, 5.1) * 7.0) as i32;
        let (cx, cy) = (x + sway, y + (wave(v.t, 3.9) * 3.0) as i32);
        for j in 0..42 {
            let u = mix(cx, x - 19, j as f32 / 42.0);
            if j % 2 == 0 {
                f.set(u, cy + j, VIOLET_16);
            }
        }
        for j in -5i32..=5 {
            let r = (5 - j.abs()) * 4 / 5;
            f.rect(
                cx - r,
                cy + j,
                2 * r + 1,
                1,
                if i == 0 { ORANGE_3 } else { VIOLET_15 },
            );
            f.rect(cx - r, cy + j, r, 1, if i == 0 { GOLD_2 } else { PINK_11 });
        }
        for j in 0..16 {
            f.set(
                cx + j / 2 + (wave(v.t - j as f32 * 0.1, 1.9) * 2.) as i32,
                cy + 6 + j,
                if i == 0 { RED_6 } else { VIOLET_12 },
            );
        }
    }
}

pub(super) fn fleet(f: &mut Frame, v: &View, near: bool) {
    // The shallow boats inside the ring pass behind the footbridge. Larger
    // crews are on the seaward side of it, in front of their reflections.
    let outer = [
        (4, 78, 2),
        (72, 76, 1),
        (96, 75, 3),
        (18, 82, 0),
        (86, 83, 4),
    ];
    let inner = [
        (3, 54, 1),
        (41, 60, 2),
        (56, 55, 0),
        (93, 54, 3),
        (98, 59, 1),
        (36, 66, 3),
        (54, 65, 2),
    ];
    let phone = [(13, 83, 2), (72, 82, 1), (89, 88, 0)];
    let boats = if v.tall {
        if !near {
            return;
        }
        &phone[..]
    } else if near {
        &outer[..]
    } else {
        &inner[..]
    };
    for (i, &(px, py, kind)) in boats.iter().enumerate() {
        let phase = v.t + i as f32 * 7.;
        let x = v.w * px / 100 + (wave(phase, 42.1) * 12.) as i32;
        let y = v.h * py / 100 + (wave(phase, 2.1) * 1.2) as i32;
        let flip = wave(phase + 10.525, 42.1) < 0.0;
        if near {
            folk::boat(f, kind, phase, x, y, flip);
        } else {
            dinghy(f, x, y, kind);
        }
        let half = if near { 10 } else { 5 };
        for j in 1..=7 {
            let slip = (wave(phase + j as f32 * 0.28, 1.9) * 3.) as i32;
            let w = 2 * half - j;
            f.rect(
                x - w / 2 + slip,
                y + j * 2,
                w,
                1,
                if j < 3 { VIOLET_11 } else { PINK_10 },
            );
            if j > 2 && slip > 0 {
                f.rect(x - 1 + slip, y + j * 2, 3, 1, WOOD_7);
            }
        }
    }
}

fn dinghy(f: &mut Frame, x: i32, y: i32, kind: u32) {
    let (cloth, shade) = match kind {
        1 => (SKY_10, BLUE_17),
        2 => (GOLD_3, ORANGE_3),
        3 => (RED_10, RED_6),
        _ => (WHITE_2, WOOD_7),
    };
    f.rect(x, y - 14, 1, 12, WOOD_3);
    for j in 0..10 {
        let width = (j * 2 + 1) / 3;
        f.rect(x - width, y - 13 + j, width, 1, cloth);
        f.rect(x + 1, y - 13 + j, (j + 1) / 3, 1, shade);
    }
    f.rect(x - 6, y - 3, 13, 1, WOOD_5);
    f.rect(x - 5, y - 2, 11, 1, RED_3);
    f.rect(x - 4, y - 1, 8, 1, PINK_2);
    f.rect(x - 8, y, 15, 1, WHITE_1 | GLOW);
    f.set(x + 4, y - 4, RED_1);
}

pub(super) fn foreground(f: &mut Frame, v: &View, at: f32) {
    let (x, y) = friends::draw(f, v.t, at, v.drift.0, v.drift.1);
    let approach = smooth(span(at, 0.42, 0.83));
    if at < 0.83 {
        let start = (
            v.w * 4 / 5 + (wave(v.t, 12.0) * 24.) as i32,
            v.h / 5 + (wave(v.t, 5.4) * 8.) as i32,
        );
        let cx = mix(start.0, x, approach) + (wave(approach, 2.0) * 22.) as i32;
        let cy = mix(start.1, y - 14, approach * approach);
        let mode = if v.t.rem_euclid(5.2) > 3.6 || at > 0.71 {
            Bird::Flap
        } else {
            Bird::Glide
        };
        folk::tern(f, mode, v.t, cx, cy, true);
    } else if at < 0.88 {
        folk::tern(f, Bird::Land, span(at, 0.83, 0.88) * 0.39, x, y, true);
    } else {
        folk::tern(f, Bird::Think, v.t, x, y, true);
    }
}
