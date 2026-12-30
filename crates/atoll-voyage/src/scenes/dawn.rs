//! The harbour on the morning after the voyage.
mod friends;

use super::title::{
    self,
    camera::{View, mix},
};
use crate::{
    Scene,
    folk::{self, Bird},
    world::blocks,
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

// Looser silhouettes in the mist still use the four-pixel skyline grid.
const INLET: &[&str] = &[
    "     rr     L",
    "    rrrr   LL",
    " LL  wo    LL  L",
    "ggggggggggggggggg",
];
const SPIT: &[&str] = &[
    "      L    rr",
    "  LL LL   rrrr   LL",
    "  LL  w    ow    LL",
    "gggggggggggggggggggg",
];

pub(super) fn distance(f: &mut Frame, v: &View) {
    let mut x = v.sun + 18 + v.drift.0 / 5;
    let mut i = 0;
    while x < v.w {
        let y = v.horizon + if i % 2 == 0 { 3 } else { 7 };
        let rows = if i % 2 == 0 { INLET } else { SPIT };
        let next = x + if i % 2 == 0 { 88 } else { 100 };
        let quiet = (v.w / 6).max(100) + 4;
        if v.closing() && x < v.w / 2 + quiet && x + 84 > v.w / 2 - quiet {
            x = next;
            i += 1;
            continue;
        }
        for (j, row) in rows.iter().rev().enumerate() {
            for (k, c) in row.bytes().enumerate() {
                let tone = match c {
                    b'g' => VIOLET_16,
                    b'r' => PINK_9,
                    b'L' => VIOLET_17,
                    b'w' => PINK_11,
                    b'o' => WOOD_8 | GLOW,
                    _ => continue,
                };
                f.rect(x + k as i32 * 4, y - (j as i32 + 1) * 4, 4, 4, tone);
            }
        }
        f.rect(x - 4, y, rows[3].len() as i32 * 4 + 8, 1, PINK_11);
        x = next;
        i += 1;
    }
    for i in 0..(v.w / 28) {
        let x = (i * 89 + (v.t * 2.7) as i32).rem_euclid(v.w + 94) - 70;
        let y = v.horizon + 3 + (i * 11) % (v.h / 8).max(1);
        f.rect(x, y, 18 + i * 9 % 42, 1, PINK_11);
    }
    // Fly the pair above the lobby so their tails never merge with the
    // parkour steps, the orchard or the two flags on the keep.
    if v.closing() {
        kite(f, v.t, v.gate.0 + 8, 15, false);
        kite(f, v.t + 0.4, v.gate.0 + 31, 24, true);
    } else if v.wide() {
        let x = v.w * 29 / 100;
        let y = v.horizon / 4;
        kite(f, v.t, x, y, false);
        kite(f, v.t + 0.4, x + 21, y + 12, true);
    } else {
        let x = if v.w < 176 { v.w - 28 } else { v.w * 61 / 100 };
        kite(f, v.t, x, (v.horizon / 5).max(11), false);
    }
}

fn kite(f: &mut Frame, t: f32, x: i32, y: i32, lilac: bool) {
    let cx = x + (wave(t, 5.1) * 6.) as i32;
    let cy = y + (wave(t, 3.9) * 3.) as i32;
    let (bright, cloth, tail) = if lilac {
        (PINK_11, VIOLET_15, VIOLET_12)
    } else {
        (GOLD_2, ORANGE_3, RED_6)
    };
    for j in (0..40).step_by(2) {
        let u = mix(cx, x - 18, j as f32 / 40.);
        f.set(u, cy + j, VIOLET_16);
    }
    f.rect(cx - 4, cy - 4, 8, 8, cloth);
    f.rect(cx - 4, cy - 4, 4, 4, bright);
    f.rect(cx, cy, 4, 4, bright);
    f.rect(cx - 4, cy + 3, 8, 1, tail);
    f.rect(cx + 3, cy - 4, 1, 8, tail);
    f.rect(cx - 4, cy - 4, 4, 1, GOLD_3);
    f.rect(cx - 1, cy - 1, 2, 2, WHITE_2 | GLOW);
    for j in 0..6 {
        f.rect(
            cx + j * 2 + (wave(t - j as f32 * 0.17, 1.9) * 1.8) as i32,
            cy + 4 + j * 2,
            3,
            2,
            if j % 2 == 0 { tail } else { bright },
        );
    }
}

pub(super) fn fleet(f: &mut Frame, v: &View, near: bool) {
    // Leave open water around the foreground group. The little sails pass
    // under the bridge rail in depth, the larger ones on the seaward side.
    let boats: &[(i32, i32, u32)] = match (v.wide(), v.small(), near) {
        (_, _, true) if v.closing() => &[(7, 85, 2), (92, 89, 3)],
        (true, _, true) => &[(8, 84, 2), (74, 73, 1), (92, 83, 3)],
        (true, _, false) if v.h >= 220 => &[(42, 57, 1), (56, 55, 0)],
        (_, _, true) if v.channel() => &[(12, 78, 2), (88, 77, 1)],
        (_, true, true) => &[(75, 64, 2)],
        (_, false, true) => &[(83, 69, 2)],
        _ => &[],
    };
    for (i, &(px, py, kind)) in boats.iter().enumerate() {
        let phase = v.t + i as f32 * 7.;
        let x = v.w * px / 100 + (wave(phase, 42.1) * v.w as f32 * 0.024) as i32;
        let y = v.h * py / 100 + (wave(phase, 2.1) * 1.2) as i32;
        let big = near && v.wide();
        dinghy(f, x, y, kind, big);
        let half = if big { 10 } else { 6 };
        for j in 1..=6 {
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

fn dinghy(f: &mut Frame, x: i32, y: i32, kind: u32, big: bool) {
    let (cloth, shade) = match kind {
        1 => (SKY_10, BLUE_17),
        2 => (GOLD_3, ORANGE_3),
        3 => (RED_10, RED_6),
        _ => (WHITE_2, WOOD_7),
    };
    let n = if big { 3 } else { 2 };
    let width = if big { 10 } else { 6 };
    let top = y - 6 - n * 4;
    for i in 0..n {
        f.rect(x - (i + 1) * 4, top + i * 4, (i + 1) * 4, 4, cloth);
        f.rect(x, top + i * 4, i * 4, 4, shade);
    }
    f.rect(x, top - 2, 1, y - top - 1, WOOD_3);
    f.rect(x + 1, top - 2, 4, 2, RED_6);
    blocks::build(
        f,
        if big { &["ppppp"] } else { &["ppp"] },
        x - width,
        y,
        4,
        &blocks::Look::default(),
    );
    f.rect(x - width, y - 1, width * 2, 1, PINK_2);
    f.rect(x - width - 2, y, width * 2 + 4, 1, WHITE_1 | GLOW);
}

pub(super) fn foreground(f: &mut Frame, v: &View, at: f32) {
    let (x, y) = friends::draw(f, v.t, at, v.drift.0, v.drift.1, v.closing());
    if v.closing() {
        return skim(f, v, at, x, y);
    }
    let approach = smooth(span(at, 0.44, 0.64));
    let bird = if v.wide() {
        folk::tern
    } else {
        folk::tern_small
    };
    if at > 0.63 {
        let size = if v.wide() { 10 } else { 4 };
        let reach = (span(at, 0.63, 0.67) * size as f32) as i32;
        f.rect(x - reach / 2, y, reach, 1, LEAF_1);
        f.rect(x - reach / 2 + 2, y + 1, reach, 1, LEAF_3);
    }
    if at < 0.64 {
        let start = (
            v.w * if v.wide() { 46 } else { 41 } / 100
                + (wave(v.t, 12.) * v.w as f32 * 0.04) as i32,
            v.h / 6 + (wave(v.t, 5.4) * v.h as f32 * 0.035) as i32,
        );
        // Come down the strip of water between the keep and market before
        // banking into the wind. The final breast height matches Bird::Land.
        let distance = approach * (0.36 + 0.64 * approach);
        let turn = span(approach, 0.58, 1.);
        let bank = wave(turn, 2.) * if v.wide() { 29. } else { 9. };
        let cx = mix(start.0, x, distance) + bank.round() as i32;
        let cy = mix(
            start.1,
            y - if v.wide() { 14 } else { 8 },
            smooth(span(approach, 0.15, 1.)),
        );
        let mode = if v.t.rem_euclid(5.2) > 3.6 || at > 0.56 {
            Bird::Flap
        } else {
            Bird::Glide
        };
        bird(f, mode, v.t, cx, cy, turn > 0.76);
    } else if at < 0.69 {
        bird(f, Bird::Land, span(at, 0.64, 0.69) * 0.49, x, y, true);
    } else {
        bird(f, Bird::Think, v.t, x, y, true);
    }
}

// Skim along the water below the closing words, settle next to the last
// traveller and fold the wings just as the friends begin to wave.
fn skim(f: &mut Frame, v: &View, at: f32, x: i32, y: i32) {
    if at < 0.51 {
        let p = smooth(span(at, 0.28, 0.51));
        let u = mix(v.yard.0 - 74, x, p);
        let lift = (wave(v.t, 3.8) * 2.).round() as i32;
        let height = mix(17 + lift, 8, smooth(span(p, 0.68, 1.)));
        folk::tern_small(f, Bird::Flap, v.t, u, y - height, true);
    } else if at < 0.56 {
        folk::tern_small(f, Bird::Land, span(at, 0.51, 0.56) * 0.49, x, y, true);
    } else {
        folk::tern_small(f, Bird::Think, v.t, x, y, true);
    }
}
