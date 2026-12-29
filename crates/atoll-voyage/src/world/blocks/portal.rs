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
    let unit = (w.min(h) / 16).min(4);
    if unit == 0 {
        return;
    }
    let cx = cell.x.saturating_add(size).saturating_sub(w / 2);
    let cy = cell.y.saturating_add(h / 2);
    if cx < -64 || cy < -64 || cx > frame.w() + 64 || cy > frame.h() + 64 {
        return;
    }
    let x = cx - 6 * unit;
    let y = cy - 6 * unit;
    // A small light travels inward along the coil. Draw the shadow first
    // so the line reads against both dark and bright phases of the glass.
    const COIL: [(i32, i32); 10] = [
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
    // Perimeter in grid steps, excluding the finishing point.
    const STEPS: i32 = 11 + 10 + 11 + 7 + 8 + 4 + 4 + 2 + 2;
    let tick = ((look.time * 17.).floor() as i32).rem_euclid(STEPS);
    let mut stamp = |u: i32, v: i32, side: i32, ink: Ink| {
        let ink = look.swap.map_or(ink, |swap| swap[ink as usize]);
        if ink & !GLOW != 0 {
            frame.rect(x + u, y + v, side, side, ink);
        }
    };
    // Leave the moving cyan glass visible around a calmer blue core.
    stamp(-unit, -unit, 14 * unit, BLUE_16);
    stamp(2 * unit, 2 * unit, 8 * unit, SKY_8);
    for shadow in [true, false] {
        let mut step = 0;
        for &[(a, b), (c, d)] in COIL.array_windows::<2>() {
            let length = (c - a).abs() + (d - b).abs();
            for i in 0..length {
                let u = (a + (c - a).signum() * i) * unit;
                let v = (b + (d - b).signum() * i) * unit;
                if shadow {
                    stamp(u, v + 1, unit + 1, BLUE_11);
                } else {
                    let ink = if (tick - step).rem_euclid(STEPS) < 9 {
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
