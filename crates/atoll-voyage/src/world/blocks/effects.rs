//! Pixel-sized effects that can be replayed from an event's age alone.

use super::tile;
use atoll_tide::{Frame, GLOW, How, Ink, Rng, Sprite, ink::*};

/// Cast a stepped shadow from a footprint starting at (x, y). The width is
/// measured in pixels. Draw the ground first. Air and luminous ink stay clear.
pub fn shadow(frame: &mut Frame, x: i32, y: i32, width: i32, size: i32) {
    if !matches!(size, 4 | 8 | 16) || width <= 0 {
        return;
    }
    let depth = size / 4;
    for v in 0..depth {
        let row = y.saturating_add(v);
        let start = x.saturating_add(1 + v / 2);
        let end = start.saturating_add(width);
        for col in start.max(0)..end.min(frame.w()) {
            let ink = frame.get(col, row);
            if ink == 0 || ink & GLOW != 0 {
                continue;
            }
            frame.set(col, row, ground_shade(ink));
        }
    }
}

// Keep the grain of shaded stone and timber. A single dark outline colour
// would flatten both materials and could brighten the deepest blue tiles.
fn ground_shade(ink: Ink) -> Ink {
    match ink {
        LEAF_6..=LEAF_8 => LEAF_4,
        LEAF_3..=LEAF_5 | SAND_1 => LEAF_1,
        LEAF_1..=LEAF_2 => SKY_1,
        WOOD_5..=WOOD_8 | GOLD_1..=GOLD_3 | SAND_2 => WOOD_3,
        WOOD_3 | WOOD_4 | ORANGE_2 | ORANGE_3 => WOOD_2,
        WOOD_2 | ORANGE_1 => WOOD_1,
        WOOD_1 | RED_1 | PINK_2 => PINK_1,
        RED_4..=RED_10 => RED_2,
        RED_2 | RED_3 => RED_1,
        PINK_6..=PINK_11 | MAGENTA_4..=MAGENTA_6 => PINK_3,
        PINK_3..=PINK_5 | MAGENTA_3 => PINK_2,
        PINK_1 | MAGENTA_2 => MAGENTA_1,
        VIOLET_14..=VIOLET_19 | WHITE_1..=WHITE_3 => VIOLET_11,
        VIOLET_8..=VIOLET_13 => VIOLET_5,
        VIOLET_4..=VIOLET_7 | INDIGO_11..=INDIGO_14 => VIOLET_2,
        VIOLET_2 | VIOLET_3 | INDIGO_7..=INDIGO_10 => INDIGO_1,
        SKY_5..=SKY_10 | TEAL_1..=TEAL_3 => SKY_3,
        SKY_3 | SKY_4 | STONE_3 | STONE_4 => SKY_1,
        BLUE_13..=BLUE_19 => BLUE_8,
        BLUE_8..=BLUE_12 => BLUE_5,
        STONE_5 => STONE_4,
        STONE_2 | MAGENTA_1 => STONE_1,
        BLUE_2..=BLUE_7 | INDIGO_1..=INDIGO_6 | VIOLET_1 | SKY_1 | SKY_2 => BLUE_1,
        _ => ink,
    }
}

/// Place one block at its left and lower edge. Use seconds since placement.
/// The tile rises from behind the ground, overshoots by exactly one pixel
/// and settles. At 0.30 seconds it can be replaced by an ordinary map cell.
pub fn place(frame: &mut Frame, which: char, x: i32, y: i32, size: i32, age: f32) {
    let Some(sprite) = tile(which, size) else {
        return;
    };
    if age < 0.0 {
        return;
    }
    let dy = if age < 0.12 {
        let t = 1.0 - age / 0.12;
        (t * t * size as f32).round() as i32
    } else if age < 0.19 {
        -1
    } else {
        0
    };
    frame.draw_with(
        sprite,
        x.saturating_add(size / 2),
        y.saturating_add(dy - 1),
        &How::default().above(y),
    );
    if (0.12..0.30).contains(&age) {
        dust(frame, sprite, x, y, (age - 0.12) / 0.18);
    }
}

/// Scatter squares of the broken tile's own ink for 0.55 seconds.
/// Remove the original cell from the map before drawing the pieces.
pub fn break_block(frame: &mut Frame, which: char, x: i32, y: i32, size: i32, age: f32) {
    if !(0.0..0.55).contains(&age) {
        return;
    }
    let Some(sprite) = tile(which, size) else {
        return;
    };
    let mut rng = Rng::new(0x71de_0000 ^ which as u32);
    let span = size / 4;
    let t = age / 0.55;
    // At impact the sixteen pieces still fit together. Throw the outside
    // pieces farther, then let each one crumble at its own rate.
    let pixels = sprite.pixels();
    for row in 0..4 {
        for col in 0..4 {
            let speed = (col as f32 - 1.5) * 0.72 + (rng.unit() - 0.5) * 0.65;
            let lift = 1.0 + rng.unit() * 1.45 - row as f32 * 0.14;
            let life = 0.72 + rng.unit() * 0.28;
            let side = (span as f32 * (1.0 - t / life)).ceil() as i32;
            let shift = (span - side) / 2;
            let dx = (size as f32 * speed * t).round() as i32;
            let dy = (size as f32 * t * (3.15 * t - lift)).round() as i32;
            let left = x.saturating_add(col * span + shift + dx);
            let top = y.saturating_add(row * span - size + shift + dy);
            for v in 0..side {
                for u in 0..side {
                    let sx = col * span + (u * span + span / 2) / side;
                    let sy = row * span + (v * span + span / 2) / side;
                    let ink = pixels[(sy * size + sx) as usize];
                    if ink != 0 {
                        frame.set(left.saturating_add(u), top.saturating_add(v), ink);
                    }
                }
            }
        }
    }
}

fn dust(frame: &mut Frame, sprite: &Sprite, x: i32, y: i32, t: f32) {
    let size = sprite.w();
    let mut rng = Rng::new(0x71de_0000 ^ u32::from(sprite.get(size / 2, size / 2)));
    let unit = size as f32;
    for i in 0..4 {
        let u = rng.range(0, size);
        let v = rng.range(0, size);
        let Some(ink) = sample(sprite, u, v) else {
            continue;
        };
        let direction = if i % 2 == 0 { 1.0 } else { -1.0 };
        let speed = 0.35 + 0.7 * rng.unit();
        let lift = 0.25 + 0.75 * rng.unit();
        let dx = unit * (0.5 + direction * (0.38 + speed * t * 0.52));
        let dy = -unit * lift * t * (1.0 - t);
        frame.set(
            x.saturating_add(dx.round() as i32),
            y.saturating_add(dy.round() as i32),
            ink,
        );
    }
}

// A thin vine or lantern contains a lot of air. Search across the chosen
// row rather than dropping unrelated colours into the debris.
fn sample(sprite: &Sprite, x: i32, y: i32) -> Option<Ink> {
    let w = sprite.w() as usize;
    let start = y as usize * w;
    let row = &sprite.pixels()[start..start + w];
    let (a, b) = row.split_at(x as usize);
    b.iter().chain(a).copied().find(|&ink| ink != 0)
}
