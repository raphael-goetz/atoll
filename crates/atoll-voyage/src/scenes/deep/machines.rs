//! The quiet single block and its harder-working neighbour.

use super::View;
use crate::art::deep::{FURNACE, FURNACE_SMALL, PEARL, PEARL_SMALL};
use atoll_tide::{Frame, GLOW, How, Rect, Rng, ease::wave, ink::*};

fn bubble(frame: &mut Frame, x: i32, y: i32, r: i32, warm: bool) {
    let (dark, rim, glint) = if warm {
        (PINK_6, RED_8, GOLD_3)
    } else {
        (BLUE_15, SKY_8, SKY_10)
    };
    if r == 0 {
        frame.set(x, y, glint | GLOW);
        return;
    }
    frame.rect(x - r, y - r, 2 * r + 1, 1, rim);
    frame.rect(x - r, y - r, 1, 2 * r, rim);
    frame.rect(x - r, y + r, 2 * r + 1, 1, dark);
    frame.rect(x + r, y - r, 1, 2 * r, dark);
    frame.rect(x - r, y - r, r, 1, glint | GLOW);
}

fn blink(frame: &mut Frame, v: &View, pulse: f32) {
    let (x, y) = v.pearl.pixel();
    let b = v.block;
    let happy = pulse < 0.44;
    let blink = (v.t + 0.15).rem_euclid(5.31) < 0.14;
    if b == 16 {
        if happy {
            frame.rect(x - 4, y - 10, 8, 5, TEAL_3);
            // Two raised, closed eyes and an open mouth.
            for dx in [-4, 1] {
                frame.set(x + dx + 1, y - 10, SKY_3);
                frame.set(x + dx, y - 9, SKY_3);
                frame.set(x + dx + 2, y - 9, SKY_3);
            }
            frame.rect(x - 2, y - 7, 4, 1, SKY_3);
            frame.rect(x - 1, y - 6, 2, 1, SKY_10 | GLOW);
        } else if blink {
            for dx in [-3, 1] {
                frame.rect(x + dx, y - 10, 2, 2, TEAL_3);
                frame.rect(x + dx, y - 9, 2, 1, SKY_3);
            }
        }
    } else if blink || happy {
        frame.rect(x - 2, y - 5, 4, 1, TEAL_3);
        frame.set(x - 2, y - 5, SKY_3);
        frame.set(x + 1, y - 5, SKY_3);
        if happy {
            frame.set(x - 2, y - 4, SKY_3);
            frame.set(x + 1, y - 4, SKY_3);
        }
    }
    if happy {
        frame.lamp(x, y - b, 2 * b, (245.0 * (1.0 - pulse / 0.44)) as u8);
    }
}

// Exhaust grilles open in sequence as the two chambers heat and cool.
fn stoke(frame: &mut Frame, v: &View) {
    let (x, y) = v.furnace.pixel();
    let b = v.block;
    for side in 0..2 {
        let start = x - b + side * b;
        let cycle = (v.t * 2.8 + side as f32 * 0.48).fract();
        let grate = (cycle * 3.0) as i32;
        let ink = if cycle < 0.34 {
            GOLD_2 | GLOW
        } else {
            ORANGE_3 | GLOW
        };
        if b == 16 {
            frame.rect(start + 5, y - 2 * b + 4 + grate * 3, 6, 1, ORANGE_2);
            frame.rect(start + 7, y - b + 7, 2, 2, ink);
            frame.rect(start + 5 + grate, y - b + 6, 2, 1, ink);
        } else {
            frame.rect(start + 2, y - 2 * b + 2 + grate * 2, 3, 1, ORANGE_2);
            frame.set(start + 3, y - b + 4, ink);
        }
    }
}

// Light scattered in the water around the casing. For the close tiles,
// the two rims cover 224 and 530 pixels. The pulse itself is cast below.
fn rim(frame: &mut Frame, v: &View, warm: bool) {
    let (x, y) = if warm { v.furnace } else { v.pearl }.pixel();
    let bed = v.pearl.y as i32;
    let (width, r, outer, inner) = if warm {
        (2 * v.block, 5 * v.block / 16, BLUE_12, INDIGO_12)
    } else {
        (v.block, v.block / 4, BLUE_11, BLUE_14)
    };
    let top = y - width;
    for (spread, ink) in [(r, outer), ((r + 1) / 2, inner)] {
        frame.rect(
            x - width / 2 - spread,
            top - spread,
            width + 2 * spread,
            bed - top + spread,
            ink,
        );
    }
}

fn reflection(frame: &mut Frame, v: &View, warm: bool) {
    let (x, bed) = v.pearl.pixel();
    let b = v.block;
    let gleam = |frame: &mut Frame, x: i32, ink| {
        let dx = (wave(v.t + x as f32 * 0.06, 2.1) * 1.6).round() as i32;
        frame.rect(x - b / 4, bed, b / 2, 1, ink | GLOW);
        frame.rect(x - b / 8 + dx, bed + 2, b / 4, 1, ink | GLOW);
        if b == 16 {
            frame.rect(x - dx - 1, bed + 4, 3, 1, ink);
        }
    };
    if warm {
        let (u, _) = v.furnace.pixel();
        gleam(frame, u - b / 2, WOOD_8);
        gleam(frame, u + b / 2, WOOD_8);
    } else {
        gleam(frame, x, SKY_10);
    }
}

fn machine(frame: &mut Frame, v: &View, warm: bool) {
    let b = v.block;
    let (x, y) = if warm { v.furnace } else { v.pearl }.pixel();
    let bed = v.pearl.y as i32;
    let (sprite, count) = match (warm, b) {
        (true, 16) => (&FURNACE, 12),
        (true, _) => (&FURNACE_SMALL, 12),
        (false, 16) => (&PEARL, 5),
        (false, _) => (&PEARL_SMALL, 5),
    };
    let top = y - sprite.h();
    if top < bed {
        rim(frame, v, warm);
        frame.rect(x - sprite.w() / 2, bed, sprite.w() + 2, 2, PINK_9);
        frame.draw_with(
            sprite,
            x,
            y - 1,
            &How {
                clip: Some(Rect::new(0, 0, frame.w(), bed)),
                ..How::default()
            },
        );
        if warm && y == bed {
            stoke(frame, v);
        }
        // Identical light footprint and bubble lifetime. Lamp strength
        // and the number of bubbles both follow the 5:12 effort ratio.
        let intensity = (0.93 + 0.07 * wave(v.t, 2.3)) * 16.0 * count as f32;
        frame.lamp(x, y - sprite.h() / 2, 2 * b, intensity as u8);
        reflection(frame, v, warm);
    }
    let mut rng = Rng::new(49);
    for i in 0..count {
        let age = (v.t * 0.36 + i as f32 / count as f32).fract();
        let phase = v.t + rng.unit() * 10.0;
        let side = if i % 2 == 0 { -1 } else { 1 };
        // The plumes flare to either side of the light strands.
        let vent = if warm {
            side * (b / 2 + (age * b as f32 * 0.72) as i32)
        } else {
            side * (age * b as f32 * 0.42) as i32
        };
        let u = x + vent + rng.range(-3, 4) + (wave(phase, 2.9) * age * 5.0) as i32;
        let radius = rng.range(1, b / 8 + 1);
        let r = if age > 0.86 { 0 } else { radius };
        bubble(frame, u, top - 2 - (age * b as f32 * 1.72) as i32, r, warm);
    }
}

pub(super) fn draw(frame: &mut Frame, v: &View, pulse: f32) {
    if v.compare > 0.0 {
        machine(frame, v, true);
    }
    machine(frame, v, false);
    blink(frame, v, pulse);
}
