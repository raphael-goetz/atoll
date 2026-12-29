//! A single stepped current joins adjacent pieces of portal glass.

use super::{Cell, Look};
use atoll_tide::{Frame, GLOW, Ink, ink::*};

pub(super) fn current(frame: &mut Frame, rows: &[&str], cell: Cell, size: i32, look: &Look) {
    // Visit the upper right corner last. Every tile under this run has
    // already appeared, even when only part of the building is visible.
    if cell.left != b'P' || cell.right == b'P' || cell.above == b'P' || cell.below != b'P' {
        return;
    }
    let top = rows.len() - 1 - cell.row;
    let end = cell.col + 1;
    let width = rows[top].as_bytes()[..end]
        .iter()
        .rev()
        .take_while(|&&c| c == b'P')
        .count();
    let height = rows[top..]
        .iter()
        .take_while(|row| {
            row.as_bytes()
                .get(end - width..end)
                .is_some_and(|run| run.iter().all(|&c| c == b'P'))
        })
        .count();
    if height < 2 {
        return;
    }
    let w = (width as i32).saturating_mul(size);
    let h = (height as i32).saturating_mul(size);
    let cx = cell.x.saturating_add(size).saturating_sub(w / 2);
    let cy = cell.y.saturating_add(h / 2);
    if cx < -64 || cy < -64 || cx > frame.w() + 64 || cy > frame.h() + 64 {
        return;
    }
    // At the horizon the opening can be only eight pixels across. Fewer
    // turns leave a whole pixel of dark glass between adjacent highlights.
    const FAR: &[(i32, i32)] = &[(0, 0), (5, 0), (5, 5), (0, 5), (0, 2), (3, 2), (3, 4)];
    const SMALL: &[(i32, i32)] = &[
        (0, 0),
        (7, 0),
        (7, 7),
        (0, 7),
        (0, 2),
        (5, 2),
        (5, 5),
        (2, 5),
        (2, 4),
        (4, 4),
    ];
    const LARGE: &[(i32, i32)] = &[
        (0, 1),
        (11, 1),
        (11, 11),
        (0, 11),
        (0, 4),
        (8, 4),
        (8, 8),
        (4, 8),
        (4, 6),
        (6, 6),
    ];
    let (coil, span, unit) = match w.min(h) {
        8 => (FAR, 6, 1),
        12 => (SMALL, 8, 1),
        n => (LARGE, 12, (n / 16).min(4)),
    };
    let x = cx - span * unit / 2;
    let y = cy - span * unit / 2;
    let steps: i32 = coil
        .array_windows::<2>()
        .map(|&[(a, b), (c, d)]| (c - a).abs() + (d - b).abs())
        .sum();
    let tick = ((look.time * (span + 5) as f32).floor() as i32).rem_euclid(steps);
    let mut stamp = |u: i32, v: i32, side: i32, ink: Ink| {
        let ink = look.swap.map_or(ink, |swap| swap[ink as usize]);
        if ink & !GLOW != 0 {
            frame.rect(x + u, y + v, side, side, ink);
        }
    };
    // Leave the moving cyan glass visible around a calmer blue core.
    if span < 12 {
        stamp(0, 0, span, BLUE_11);
    } else {
        stamp(-unit, -unit, 14 * unit, BLUE_16);
        stamp(2 * unit, 2 * unit, 8 * unit, SKY_8);
    }
    for shadow in [true, false] {
        if shadow && span < 12 {
            continue;
        }
        let mut step = 0;
        for &[(a, b), (c, d)] in coil.array_windows::<2>() {
            let length = (c - a).abs() + (d - b).abs();
            for i in 0..length {
                let u = (a + (c - a).signum() * i) * unit;
                let v = (b + (d - b).signum() * i) * unit;
                if shadow {
                    stamp(u, v + 1, unit + 1, BLUE_11);
                } else {
                    let ink = if (tick - step).rem_euclid(steps) < span * 3 / 4 {
                        SKY_10
                    } else {
                        SKY_9
                    };
                    stamp(u, v, unit, ink | GLOW);
                }
                step += 1;
            }
        }
    }
}
