//! The first wash of colour goes into the water. Land absorbs it more slowly.
use super::Map;
use crate::Side;
use atoll_tide::{
    Frame, GLOW, Ink, Rect, bayer,
    ease::{smooth, span, wave},
    ink::*,
};

pub(super) fn unroll(f: &mut Frame, map: Map, at: f32, t: f32) {
    let a = map.area;
    let roller = a.x + (a.w as f32 * (0.32 + 0.78 * smooth(span(at, 0.0, 0.12)))) as i32;
    let wash = a.x - 34 + ((a.w + 98) as f32 * smooth(span(at, 0.055, 0.204))) as i32;
    let dye: [Ink; 256] = std::array::from_fn(|i| match i as Ink & !GLOW {
        SKY_1 | SKY_2 => WOOD_8,
        SKY_5 | SKY_7 | SKY_9 | SKY_10 => WOOD_4,
        GOLD_1 | GOLD_2 | GOLD_3 => ORANGE_1,
        LEAF_6..=LEAF_8 | WHITE_1..=WHITE_3 | WOOD_6..=WOOD_8 => GOLD_3,
        LEAF_1..=LEAF_5 | RED_3..=RED_8 => WOOD_3,
        VIOLET_14..=VIOLET_19 | INDIGO_14 => WOOD_5,
        _ => WOOD_2,
    });
    let r = 9;
    for y in a.y..a.bottom() {
        let v = y - a.y;
        let lip = roller + (wave(v as f32, 160.0) * 2.0) as i32;
        let front = wash + (wave(v as f32 + t, 63.0) * 8.0 + wave(v as f32, 23.0) * 3.0) as i32;
        let row = f.row(y);
        for x in a.x..a.right() {
            let pixel = &mut row[x as usize];
            let u = x - lip;
            if u > r {
                *pixel = if u < r + 4 { BLUE_5 } else { SKY_1 };
            } else if u >= -r {
                *pixel = match u {
                    -9..=-7 => WOOD_3,
                    -6..=-4 => WOOD_5,
                    -3..=1 => GOLD_3,
                    2..=4 => WOOD_8,
                    5..=7 => WOOD_4,
                    _ => WOOD_2,
                } | GLOW;
            } else {
                let sea = matches!(*pixel, SKY_1 | SKY_2 | SKY_5 | SKY_7);
                let d = x - front + if sea { 0 } else { 24 };
                if d > i32::from(bayer(x, y)) - 8 {
                    let trim = matches!(v, 4 | 7)
                        || v == a.h - 6
                        || v == a.h - 9
                        || x - a.x == 5
                        || x - a.x == 8;
                    *pixel = if trim { WOOD_3 } else { dye[*pixel as usize] } | GLOW;
                } else if d > -10 && sea {
                    *pixel = SKY_7;
                }
            }
        }
    }
}

/// Keep the list over dark, quiet water, even during a long camera move.
pub(super) fn margin(f: &mut Frame, a: Rect, side: Side, rise: f32) {
    let (w, h) = (f.w(), f.h());
    // At sea level, the water and sky continue into the shade under the list.
    let dusk = (rise * 64.0) as i32;
    let horizon = a.y + (a.h as f32 * rise * 0.56) as i32;
    let (xs, ys) = match side {
        Side::Top => (0..w, 0..a.y),
        Side::Right => (a.right()..w, 0..h),
        _ => (0..a.x, 0..h),
    };
    for y in ys {
        let row = f.row(y);
        if dusk == 0 {
            let end = if side == Side::Top && a.y - y > 15 {
                w
            } else if side == Side::Left {
                a.x - 15
            } else {
                0
            };
            if end > 0 {
                let end = end as usize;
                row[..end].fill(SKY_1);
                for (offset, period) in [(-2 * y, 93), (3 * y, 132)] {
                    for u in (offset.rem_euclid(period) as usize..end).step_by(period as usize) {
                        row[u] = SKY_2;
                    }
                }
            }
            if end >= w {
                continue;
            }
        }
        let start = if dusk == 0 && side == Side::Left {
            (a.x - 15).max(0)
        } else {
            xs.start
        };
        for x in start..xs.end {
            let space = match side {
                Side::Top => a.y - y,
                Side::Right => x - a.right(),
                _ => a.x - x,
            };
            let grain = i32::from(bayer(x, y));
            if dusk > 0 && y < horizon + a.h / 2 && side != Side::Top {
                let c = row[x as usize] & !GLOW;
                let dark = match c {
                    INDIGO_1..=INDIGO_6 | BLUE_1..=BLUE_6 | VIOLET_1..=VIOLET_4 => INDIGO_2,
                    PINK_6..=PINK_11 | RED_6..=RED_10 | WOOD_5..=WOOD_8 => VIOLET_3,
                    _ => INDIGO_5,
                };
                if space * 16 > grain * dusk {
                    row[x as usize] = if dusk > grain * 4 { dark } else { SKY_1 };
                }
            } else if space > grain {
                let c = if (x + 2 * y).rem_euclid(93) < 2 || (x - 3 * y).rem_euclid(132) < 2 {
                    SKY_2
                } else {
                    SKY_1
                };
                row[x as usize] = c;
            }
        }
    }
}

/// A double ruled edge with little brass joints, drawn inside the picture.
pub(super) fn border(f: &mut Frame) {
    let (w, h) = (f.w(), f.h());
    for x in (0..w).step_by(4) {
        let d = if (x / 4) % 13 == 3 || (x / 4) % 17 == 7 {
            2
        } else {
            1
        };
        f.rect(x, 0, 4, d, WOOD_4 | GLOW);
        f.rect(w - x - 4, h - d, 4, d, WOOD_3 | GLOW);
    }
    for y in (0..h).step_by(4) {
        let d = if (y / 4) % 11 == 6 { 2 } else { 1 };
        f.rect(0, y, d, 4, WOOD_4 | GLOW);
        f.rect(w - d, h - y - 4, d, 4, WOOD_3 | GLOW);
    }
    for (x, y, sx, sy) in [
        (0, 0, 1, 1),
        (w - 1, 0, -1, 1),
        (0, h - 1, 1, -1),
        (w - 1, h - 1, -1, -1),
    ] {
        for j in 0..10 {
            f.set(x + sx * j, y + sy * 3, GOLD_2 | GLOW);
            f.set(x + sx * 3, y + sy * j, GOLD_2 | GLOW);
        }
        f.rect(x + sx * 3 - 1, y + sy * 3 - 1, 3, 3, ORANGE_3 | GLOW);
        f.set(x + sx * 3, y + sy * 3, GOLD_3 | GLOW);
    }
}
