//! A little red skiff. The anchor is the centre of its waterline.
use crate::{
    art::dawn::{CUBE_BLUE_12, CUBE_BLUE_16, CUBE_RED_12, CUBE_RED_16},
    world::blocks::{self, Look},
};
use atoll_tide::{Frame, GLOW, How, Ink, ease::wave, ink::*};

const SKIFF: [&str; 2] = ["lpppppl", " ppppp "];
const DISTANT: [&str; 2] = ["lpppppppl", " ppppppp "];

// Red lacquer on the same timbers as the docks.
static SUNLIT: [Ink; 256] = lacquer([PINK_1, RED_1, RED_3, ORANGE_2, ORANGE_3]);
static SHADED: [Ink; 256] = lacquer([MAGENTA_1, PINK_1, RED_1, RED_2, RED_3]);

const fn lacquer(ramp: [Ink; 5]) -> [Ink; 256] {
    let mut swap = [0; 256];
    let mut i = 0;
    while i < swap.len() {
        swap[i] = match i as Ink {
            WOOD_1..=WOOD_5 => ramp[i - WOOD_1 as usize],
            other => other,
        };
        i += 1;
    }
    swap
}

pub(super) fn draw(f: &mut Frame, t: f32, x: i32, y: i32) {
    if x > f.w() + 40 || y > f.h() + 62 {
        return;
    }
    let small = f.w() < 176 || f.h() < 125;
    let (s, half, rows) = if small {
        (4, 20, DISTANT)
    } else {
        (8, 32, SKIFF)
    };
    let bob = 1.3 * wave(t, 2.85) + 0.6 * wave(t, 4.7);
    let y = y + (bob * s as f32 / 8.0).round() as i32;
    let roll = (1.5 * wave(t, 3.8) + 0.5 * wave(t, 1.65)).round() as i32;
    let deck = y - 2 * s;
    let bow = x - half;
    let stern = x + half - s;
    wake(f, t, bow, stern, y, s);
    sail(f, t, x + 8, deck, s, if small { roll / 2 } else { roll });
    crew(f, t, x, deck, s, roll / 2);
    for (row, bottom, swap) in [(rows[1], y, &SHADED), (rows[0], y - s, &SUNLIT)] {
        let look = Look {
            swap: Some(swap),
            ..Look::default()
        };
        blocks::build(f, &[row], bow, bottom, s, &look);
    }

    // Gilded gunwale, raised ends and a square scroll cut into the prow.
    f.rect(bow, deck, stern - bow, 1, ORANGE_3);
    f.rect(bow + s, deck, 2 * s, 1, GOLD_2);
    f.rect(bow + s, deck + 1, stern - bow - 2 * s, 1, ORANGE_2);
    if !small {
        // Copper bands strap the sunlit rail to the shaded keel.
        for u in [bow + 2 * s, stern - 2 * s] {
            f.rect(u - 1, deck + 2, 3, s + 3, RED_1);
            f.rect(u - 1, deck + 2, 2, s + 2, RED_3);
            f.rect(u - 1, deck + 2, 2, 2, ORANGE_3);
            f.set(u - 1, deck + 2, GOLD_3);
            f.set(u - 1, deck + s + 2, ORANGE_2);
        }
    }
    f.rect(bow + s, y - 1, stern - bow - 2 * s, 1, PINK_1);
    for u in [bow, stern - s] {
        f.rect(u, deck - s / 2, s, s / 2, PINK_1);
        f.rect(u, deck - s / 2, s - 1, s / 2 - 1, RED_3);
        f.rect(u, deck - s / 2, s - 1, 1, GOLD_2);
        f.rect(u + s / 4, deck - s / 4, s / 4, s / 4, ORANGE_3);
    }
    let swing = (1.3 * wave(t, 2.12)).round() as i32;
    let hook = stern + s / 2;
    f.rect(stern - s / 2, deck - s, s / 4, s, RED_1);
    f.rect(stern - s / 2, deck - s, s + 1, 2, PINK_1);
    f.rect(stern - s / 2, deck - s, s + 1, 1, ORANGE_3);
    f.line(hook, deck - s + 1, hook + swing, deck - s / 2, PINK_1);
    blocks::build(f, &["n"], stern + swing, deck + s / 2, s, &Look::default());
    let flame = 216.0 + 17.0 * wave(t, 0.47) + 12.0 * wave(t, 0.31);
    f.lamp(hook + swing, deck, 2 * s, flame as u8);
    reflection(f, t, bow, stern, y, s);
}

fn crew(f: &mut Frame, t: f32, x: i32, deck: i32, s: i32, lean: i32) {
    let beat = t.rem_euclid(13.2);
    // The scarf goes up first. A moment later the bun turns to follow the hand.
    let reach = ((0.95 - beat)
        .max((beat - 2.85).min(8.65 - beat))
        .max(beat - 12.65)
        * 10.0)
        .clamp(0.0, 4.0) as i32;
    let glance = ((beat - 3.5)
        .min(5.95 - beat)
        .max((beat - 9.3).min(10.6 - beat))
        * 10.0)
        .clamp(0.0, 3.0) as usize;
    // The pair is closer than the islanders. Their profiles are the same
    // drawings we see again on the bluff as they turn to wave.
    let (red, blue, red_x, blue_x) = if s == 4 {
        (&CUBE_RED_12, &CUBE_BLUE_12, x - 10 + lean, x + 3 + lean)
    } else {
        (&CUBE_RED_16, &CUBE_BLUE_16, x - 17 + lean, x + lean)
    };
    let feet = deck + 1 - lean;
    let breath = usize::from(wave(t, 3.1) > 0.5);
    f.draw_with(
        blue.at(glance.max(breath)),
        blue_x,
        deck + 1,
        &How {
            flip: true,
            ..How::default()
        },
    );
    let pose = match reach {
        4 => 3,
        0 => usize::from(wave(t, 2.7) > 0.4),
        _ => 2,
    };
    f.draw(red.at(pose), red_x, feet);
    // The pair blink in turn while studying the island in profile.
    let step = s / 4;
    let eye = 7 + 3 * step;
    if glance == 3 && (4.72..4.85).contains(&beat) {
        let u = blue_x - 1 - 2 * step;
        f.rect(u, deck + 1 - eye, 2 * step, step, WOOD_5);
        f.rect(u, deck + step - eye, 2 * step, 1, ORANGE_1);
    }
    if pose == 3 && (6.1..6.23).contains(&beat) {
        let u = red_x - 2 - 2 * step;
        f.rect(u, feet - eye, 2 * step, step, WOOD_3);
        f.rect(u, feet + step - 1 - eye, 2 * step, 1, MAGENTA_1);
    }
    if reach == 0 {
        return;
    }
    // A foreshortened sleeve opens in four square steps, clear of the bow.
    let cuff = red_x - 5 - step * reach;
    let hand = feet - 4 - step * reach;
    f.rect(
        red_x - 4 - step,
        feet - 2 - 2 * step,
        3 + step,
        2 + 2 * step,
        RED_2,
    );
    f.rect(cuff, hand, 2 + step, 2 + step, RED_3);
    f.rect(cuff, hand, 2 + step, 2, RED_7);
    f.rect(cuff + 1 + step, hand + 2, reach + 1, reach, RED_4);
    f.rect(cuff + 1 + step, hand + 2, reach + 1, 1, RED_8);
    if reach >= 3 && s == 8 {
        f.rect(red_x - 8, feet - 8, 4, 5, RED_4);
        f.rect(red_x - 8, feet - 8, 4, 1, RED_8);
        f.rect(red_x - 6, feet - 6, 3, 2, RED_7);
    }
    f.rect(cuff - 1 - step, hand - 1, 1 + step, 1 + step, WOOD_5);
    f.rect(cuff - 3 - step, hand - 1, 3 + step, 1, GOLD_3);
}

fn sail(f: &mut Frame, t: f32, mast: i32, deck: i32, s: i32, roll: i32) {
    let top = deck - 5 * s - i32::from(s == 4) * s;
    let foot = top + 4 * s - s / 4;
    let spar = mast + roll;
    let wind = i32::from(wave(t, 1.8) > 0.0);
    // The lee panel sits in peach shade. The sun catches each folded edge.
    for row in 0..3 {
        let v = foot - (3 - row) * s;
        let u = spar - (row + 1) * s;
        let width = (row + 1) * s;
        f.rect(u, v, width, s, GOLD_3);
        f.rect(u, v, width, 1, WHITE_2);
        f.rect(u, v, 1, s, WOOD_8);
        f.rect(spar - s / 2, v, s / 2, s, WOOD_8);
        f.rect(spar, v, width, s, WOOD_5);
        f.rect(spar, v, width - s / 2, s - 1, WOOD_8);
        f.rect(spar, v, width, 1, GOLD_3);
    }
    f.rect(spar - 3 * s, foot - 1, 6 * s, 1, ORANGE_2);
    f.rect(spar - 1, top, 1 + s / 4, foot - top, RED_1);
    f.rect(spar - 1, top, 1, foot - top, ORANGE_3);
    f.rect(mast - 1, foot, 1 + s / 4, deck - foot, RED_1);
    f.rect(mast - 1, foot, 1, deck - foot, ORANGE_3);
    f.rect(
        spar.min(mast) - 1,
        foot - 1,
        1 + s / 4 + roll.abs(),
        2,
        GOLD_2,
    );
    f.rect(spar, top, s, s / 2, RED_7);
    f.rect(spar + s, top + wind, s, s / 2, RED_3);
    f.rect(spar, top, s, 1, RED_10);
    f.rect(spar - 1, top - 1, 2, 2, GOLD_2 | GLOW);
}

fn reflection(f: &mut Frame, t: f32, bow: i32, stern: i32, y: i32, s: i32) {
    // Fold the real planks at the waterline. Each ripple takes a different slip.
    for depth in 0..2 * s {
        let swell = wave(t - depth as f32 * 0.193, 1.47);
        let shimmer = wave(t - depth as f32 * 0.39, 1.17);
        let slip = ((1.4 + depth as f32 * 0.16) * swell + 2.0 * shimmer).round() as i32;
        if depth > s && shimmer < -0.6 {
            continue;
        }
        let inset = if depth < s { s } else { 0 };
        let offset = depth * depth * 3 + slip;
        for u in bow + inset..stern - inset {
            if (u + offset).rem_euclid(3 * s) < depth - 1 {
                continue;
            }
            let ink = match f.get(u, y - 1 - depth) {
                GOLD_2 | ORANGE_3 => RED_8,
                ORANGE_2 | RED_3 if shimmer > 0.0 => RED_6,
                ORANGE_2 | RED_3 => PINK_5,
                RED_2 | RED_1 => PINK_3,
                PINK_1 | MAGENTA_1 => VIOLET_2,
                _ => INDIGO_1,
            };
            f.set(u + slip, y + depth, ink);
        }
        if depth > s / 2 && shimmer > -0.8 {
            let glow = if swell > -0.35 { ORANGE_3 } else { ORANGE_2 };
            let u = stern + slip / 2;
            f.rect(u, y + depth, s, 1, PINK_3);
            f.rect(u + s / 4, y + depth, s / 2, 1, glow);
            if depth > s && shimmer > 0.0 {
                f.rect(u + s / 4, y + depth, s / 4, 1, GOLD_2 | GLOW);
            }
        }
    }
}

fn wake(f: &mut Frame, t: f32, bow: i32, stern: i32, y: i32, s: i32) {
    for slope in [3, 5] {
        for d in 0..3 * s {
            let crest = wave(t - d as f32 * 0.17 + slope as f32 * 0.2, 1.13);
            let u = stern - s + d * slope + (crest * 2.0) as i32;
            let v = y - (slope - 2) * s / 4 + d;
            let width = slope + 3 + (3.0 * crest) as i32;
            if d < s || crest > -0.5 {
                f.rect(u, v, width, 2, VIOLET_8);
            }
            if d < s / 2 || crest > 0.1 {
                let ink = if d < s { VIOLET_19 } else { INDIGO_14 };
                f.rect(u - 1, v, width, 1, ink);
            }
        }
    }
    let spray = (2.6 * wave(t, 1.23)).round() as i32;
    f.rect(bow - s + spray, y - s / 2, s * 2, 1, VIOLET_17);
    f.rect(bow - s / 2, y - s / 2 - 1, s, 1, VIOLET_19);
    f.rect(bow - s / 4, y - s / 2, s / 2, 1, WHITE_2);
    if spray > 0 {
        f.rect(bow - s / 2, y - s / 2 - spray - 1, 2, 1, VIOLET_19);
    }
    f.rect(bow + spray, y - 2, s + 2, 1, VIOLET_18);
    f.rect(bow + s / 2, y, s + 2, 1, VIOLET_16);
}
