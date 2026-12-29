//! The stone rises in one piece. The little buildings assemble row by row.

use super::layout::{Island, Place::*};
use crate::world::{
    blocks::{self, Look},
    fx, sea,
};
use atoll_tide::{
    Frame, GLOW, How, Ink, Rect,
    ease::{smooth, span, wave},
    ink::*,
};

// Violet haze lifts the shadows on the far shore. Small amber windows stay
// readable without competing with the working light in the foreground.
const HAZE: [Ink; 256] = {
    let mut swap = [0; 256];
    let mut i = 0;
    while i < 256 {
        let c = i as Ink & !GLOW;
        swap[i] = match c {
            WOOD_1 | RED_1 | PINK_1 | VIOLET_1 => INDIGO_5,
            WOOD_2 => VIOLET_6,
            RED_2 => PINK_3,
            RED_3 => PINK_5,
            RED_4 => RED_6,
            LEAF_6..=LEAF_8 => LEAF_5,
            GOLD_2 | WHITE_2 | WHITE_3 => WOOD_8 | GLOW,
            _ => i as Ink,
        };
        i += 1;
    }
    swap
};

pub(super) fn paint(f: &mut Frame, island: Island, t: f32) {
    let grass = island.grass();
    if grass >= island.water {
        return;
    }
    let left = island.left();
    let size = island.size;
    let swap = island.far().then_some(&HAZE);
    let clip = Rect::new(left, grass, island.width(), island.water - grass);
    // Crop only the submerged part of the lowest row during the lift.
    for (row, line) in island.plan.cliff.iter().enumerate() {
        let bottom = grass + (row as i32 + 1) * size;
        for (col, ch) in line.chars().enumerate() {
            if let Some(tile) = blocks::tile(ch, size) {
                let x = left + col as i32 * size;
                f.draw_with(
                    tile,
                    x + size / 2,
                    bottom - 1,
                    &How {
                        clip: Some(clip),
                        swap,
                        ..How::default()
                    },
                );
                if bottom < island.water && row + 1 == island.plan.cliff.len() {
                    f.rect(x, bottom, size, island.water - bottom, VIOLET_2);
                }
            }
        }
    }

    let roof = island.plan.roof;
    let count = roof
        .iter()
        .flat_map(|r| r.bytes())
        .filter(|&b| b != b' ')
        .count();
    let progress = count as f32 * smooth(span(island.phase, 0.60, 0.81));
    let shown = progress as usize;
    let look = Look {
        time: t,
        shown,
        lit: island.phase >= 0.81,
        swap,
    };
    blocks::build(f, roof, left, grass, size, &look);
    blocks::cast_with(f, roof, left, grass, size, &look);
    if progress.fract() > 0. {
        // The fractional cell is the one still moving. Scroll gives its age
        // so the pop and the chips also run backwards without any history.
        let mut used = 0;
        for (row, line) in roof.iter().rev().enumerate() {
            for (col, ch) in line.bytes().enumerate() {
                if ch == b' ' {
                    continue;
                }
                used += 1;
                if used == shown + 1 {
                    let x = left + col as i32 * size;
                    let y = grass - row as i32 * size;
                    blocks::place(f, char::from(ch), x, y, size, progress.fract() * 0.30);
                    f.lamp(x + size / 2, y - size / 2, size, 150);
                    return;
                }
            }
        }
    }
    if look.lit {
        let (x, y) = light_source(island);
        let pulse = 0.91 + 0.08 * wave(t + island.x as f32, 2.7);
        let intensity = (island.light() * pulse * 255.) as u8;
        if island.place == Lighthouse {
            let angle = wave(t + 0.6, 9.5) * 0.15;
            f.beam(x, y, angle, 0.09, size * 15, intensity / 2);
            f.beam(
                x,
                y,
                std::f32::consts::PI + angle,
                0.08,
                size * 13,
                intensity / 3,
            );
        }
        if !island.far() {
            f.lamp(x, y, size * 3, intensity);
        }
    }
}

fn light_source(island: Island) -> (i32, i32) {
    let s = island.size;
    let lamp = match island.place {
        Gate => b'n',
        Lighthouse | Store | Workshop => b'o',
        Arena => b't',
    };
    for (row, line) in island.plan.roof.iter().enumerate() {
        if let Some(col) = line.bytes().position(|c| c == lamp) {
            return (
                island.left() + col as i32 * s + s / 2,
                island.top() + row as i32 * s + s / 2,
            );
        }
    }
    (island.x, island.grass() - s)
}

pub(super) fn reflection(f: &mut Frame, island: Island, cut: i32, t: f32) {
    let y = island.water;
    let length = if island.far() { (cut - y) / 2 } else { cut - y };
    let width = if island.far() { 0.40 } else { 0.78 };
    let size = (island.size as f32 * width * island.light()).round() as i32;
    if size == 0 {
        return;
    }
    if island.place == Gate {
        let col = island
            .plan
            .roof
            .iter()
            .find_map(|r| r.find('P'))
            .unwrap_or(1) as i32;
        sea::shine(
            f,
            island.left() + col * island.size + size,
            y,
            size,
            length,
            SKY_9,
            t,
        );
    }
    sea::shine(f, light_source(island).0, y, size, length, GOLD_2, t);
}

// Underwater stone keeps its tile pattern, but loses the sunlit peach edges.
const SUBMERGED: [Ink; 256] = {
    let mut swap = [0; 256];
    let mut i = 0;
    while i < 256 {
        let c = i as Ink & !GLOW;
        swap[i] = match c {
            0 => 0,
            SKY_6..=SKY_10 | TEAL_3 | WHITE_1..=WHITE_3 => i as Ink,
            VIOLET_17..=VIOLET_19 | VIOLET_15 => BLUE_17,
            VIOLET_11 | VIOLET_9 => BLUE_13,
            VIOLET_6 | VIOLET_5 => BLUE_8,
            _ => BLUE_4,
        };
        i += 1;
    }
    swap
};

pub(super) fn root(f: &mut Frame, island: Island, cut: i32, t: f32) {
    let p = island.phase;
    if p <= 0. {
        return;
    }
    let s = island.size;
    let w = island.width();
    let h = island.plan.root.len() as i32 * s;
    let rows = (smooth(span(p, 0., 0.19)) * island.plan.root.len() as f32).ceil() as usize;
    let shape = &island.plan.root[..rows];
    let look = Look {
        time: t,
        swap: Some(&SUBMERGED),
        ..Look::default()
    };
    let bottom = cut + rows as i32 * s;
    blocks::build(f, shape, island.left(), bottom, s, &look);
    blocks::cast_with(f, shape, island.left(), bottom, s, &look);
    let pulse = (t * 0.44 + island.x as f32 * 0.08).fract();
    for (row, line) in shape.iter().enumerate() {
        if let Some(col) = line.find('x') {
            let x = island.left() + col as i32 * s + s / 2;
            let y = cut + row as i32 * s + s / 2;
            let power = (1. - (pulse - (bottom - y) as f32 / h as f32).abs() * 3.).max(0.);
            f.lamp(x, y, s * 2, (power * 210.) as u8);
        }
    }
    if island.far() {
        return;
    }
    for side in [-1, 1] {
        for i in 0..(s * 2 / 3) {
            let phase = (t * (0.14 + i as f32 * 0.008)
                + i as f32 * 0.21
                + side as f32 * 0.19
                + island.x as f32 * 0.17)
                .rem_euclid(1.);
            let yy = cut + ((1. - phase) * h as f32 * 0.86) as i32;
            let reach = w as f32 * (0.26 + phase * 0.24);
            let xx = island.x + side * reach as i32 + (wave(t + i as f32, 2.9) * 2.) as i32;
            let radius = if i == 0 && s == 8 { 2 } else { i % 2 };
            fx::bubble(f, xx, yy + 3, radius, SKY_9);
        }
    }
}
