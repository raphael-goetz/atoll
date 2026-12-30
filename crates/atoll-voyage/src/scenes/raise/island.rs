//! The stone rises in one piece. The little buildings assemble row by row.

use super::{
    layout::{IGNITION, Island},
    light,
};
use crate::world::{
    blocks::{self, Look},
    fx,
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
    let progress = count as f32 * smooth(span(island.phase, 0.60, IGNITION));
    let shown = progress as usize;
    let look = Look {
        time: t,
        shown,
        lit: island.lit(),
        swap,
    };
    // Flowers and low shrubs ride up with the turf while the stone is still
    // dripping. Roof foliage waits for the walls that support it.
    if let Some(line) = roof.last() {
        let unbuilt = line
            .bytes()
            .enumerate()
            .filter(|&(_, ch)| ch != b' ')
            .skip(shown);
        for (col, ch) in unbuilt {
            if ground_cover(ch) {
                let age = (island.phase - 0.46 - 0.005 * col as f32) * 4.;
                blocks::place(
                    f,
                    char::from(ch),
                    left + col as i32 * size,
                    grass,
                    size,
                    age,
                );
            }
        }
    }
    light::local(f, island, t);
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
                    if row == 0 && ground_cover(ch) {
                        return;
                    }
                    let x = left + col as i32 * size;
                    let y = grass - row as i32 * size;
                    blocks::place(f, char::from(ch), x, y, size, progress.fract() * 0.30);
                    f.lamp(x + size / 2, y - size / 2, size, 150);
                    return;
                }
            }
        }
    }
}

fn ground_cover(code: u8) -> bool {
    matches!(code, b'*' | b'L' | b'M')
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
    let rows = (smooth(span(p, 0.01, 0.18)) * island.plan.root.len() as f32).round() as usize;
    let shape = &island.plan.root[..rows];
    let look = Look {
        time: t,
        swap: Some(&SUBMERGED),
        ..Look::default()
    };
    let bottom = cut + rows as i32 * s;
    blocks::build(f, shape, island.left(), bottom, s, &look);
    blocks::cast_with(f, shape, island.left(), bottom, s, &look);
    let pulse = (t * 0.32 + island.x as f32 * 0.08).fract();
    let mut last = None;
    for (row, line) in shape.iter().enumerate() {
        if let Some(col) = line.find('x') {
            let x = island.left() + col as i32 * s + s / 2;
            let y = cut + row as i32 * s + s / 2;
            let power = (1. - (pulse - (bottom - y) as f32 / h as f32).abs() * 3.).max(0.);
            if let Some((u, v)) = last {
                vein(f, (u, v), (x, y), power);
            }
            last = Some((x, y));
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

// The ore follows the seams between stepped blocks. A pulse climbs the
// joint, leaving a dim blue line visible in the shadow of each crystal.
fn vein(f: &mut Frame, (ax, ay): (i32, i32), (bx, by): (i32, i32), power: f32) {
    let seam = (ay + by) / 2;
    let color = match (power * 4.) as i32 {
        0 => SKY_6,
        1 => SKY_9,
        2 => TEAL_3 | GLOW,
        _ => SKY_10 | GLOW,
    };
    f.line(ax + 1, ay + 1, ax + 1, seam, BLUE_18);
    f.line(ax, seam + 1, bx, seam + 1, BLUE_18);
    f.line(bx + 1, seam + 1, bx + 1, by - 1, BLUE_18);
    f.line(ax, ay + 1, ax, seam, color);
    f.line(ax, seam, bx, seam, color);
    f.line(bx, seam, bx, by - 1, color);
}
