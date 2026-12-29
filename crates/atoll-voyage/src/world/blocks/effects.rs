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
            let shade = match ink {
                LEAF_6..=LEAF_8 => LEAF_4,
                LEAF_3..=LEAF_5 => LEAF_1,
                LEAF_1..=LEAF_2 => SKY_1,
                WOOD_5..=WOOD_8 | GOLD_1..=GOLD_3 => WOOD_3,
                WOOD_3 | WOOD_4 => WOOD_2,
                WOOD_1 | WOOD_2 => PINK_1,
                RED_4..=RED_10 => RED_2,
                RED_1..=RED_3 => PINK_1,
                VIOLET_14..=VIOLET_19 | WHITE_1..=WHITE_3 => VIOLET_11,
                VIOLET_8..=VIOLET_13 => VIOLET_6,
                SKY_5..=SKY_10 | TEAL_1..=TEAL_3 => SKY_3,
                BLUE_9..=BLUE_19 => BLUE_5,
                _ => INDIGO_2,
            };
            frame.set(col, row, shade);
        }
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
        chips(frame, sprite, x, y, (age - 0.12) / 0.18, true);
    }
}

/// Scatter squares of the broken tile's own ink for 0.55 seconds.
/// Remove the original cell from the map before drawing the pieces.
pub fn break_block(frame: &mut Frame, which: char, x: i32, y: i32, size: i32, age: f32) {
    if !(0.0..0.55).contains(&age) {
        return;
    }
    if let Some(sprite) = tile(which, size) {
        chips(frame, sprite, x, y, age / 0.55, false);
    }
}

fn chips(frame: &mut Frame, sprite: &Sprite, x: i32, y: i32, t: f32, placing: bool) {
    let size = sprite.w();
    let mut rng = Rng::new(0x71de_0000 ^ u32::from(sprite.get(size / 2, size / 2)));
    let count = if placing { 4 } else { size + 2 };
    let unit = size as f32;
    for i in 0..count {
        let u = rng.range(0, size);
        let v = rng.range(0, size);
        let Some(ink) = sample(sprite, u, v) else {
            continue;
        };
        let direction = if i % 2 == 0 { 1.0 } else { -1.0 };
        let speed = 0.35 + 0.7 * rng.unit();
        let lift = 0.25 + 0.75 * rng.unit();
        let (dx, dy) = if placing {
            (
                unit * (0.5 + direction * (0.38 + speed * t * 0.52)),
                -unit * lift * t * (1.0 - t),
            )
        } else {
            (
                u as f32 + unit * direction * t * speed * 1.35,
                v as f32 - unit + unit * t * (2.5 * t - 1.9 * lift),
            )
        };
        let side = if placing { 1 } else { (size / 6 + 1).min(3) };
        let side = (side as f32 * (1.0 - t)).ceil() as i32;
        frame.rect(
            x.saturating_add(dx.round() as i32),
            y.saturating_add(dy.round() as i32),
            side,
            side,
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
