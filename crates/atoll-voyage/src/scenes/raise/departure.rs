//! Once the lights come on, the crew greets the first outbound boat.

use super::layout::Layout;
use crate::{
    folk::{Act, Person, boat, person, person_small},
    world::{
        blocks,
        sea::{self, Sea},
        sky,
    },
};
use atoll_tide::{
    Frame, GLOW, Rect,
    ease::{smooth, span},
    ink::*,
};

pub(super) fn connect(f: &mut Frame, layout: &Layout, at: f32, t: f32) {
    if at <= 0.8 {
        return;
    }
    for (i, [a, b]) in [[0, 4], [4, 1], [1, 3], [3, 2]].into_iter().enumerate() {
        let start = 0.8 + i as f32 * 0.028;
        let progress = smooth(span(at, start, start + 0.056));
        if progress <= 0. {
            continue;
        }
        let from = layout.islands[a];
        let to = layout.islands[b];
        let (x0, x1) = (from.x, to.x);
        let distance = (x0 - x1).max(1);
        let y0 = from.water - from.size;
        let y1 = to.water - to.size;
        let pulse = (t * 1.25 - i as f32).rem_euclid(4.);
        let mut prev = (x0, y0);
        for d in 0..=(progress * distance as f32).round() as i32 {
            let p = d as f32 / distance as f32;
            let x = x0 - d;
            let sag = distance as f32 * 0.37 * p * (1. - p);
            let y = y0 + ((y1 - y0) as f32 * p + sag).round() as i32;
            let hot = (p - pulse).abs() < 0.08 || (progress < 1. && p > progress - 0.08);
            f.line(prev.0, prev.1 + 1, x, y + 1, BLUE_18);
            f.line(
                prev.0,
                prev.1,
                x,
                y,
                if hot { WHITE_3 } else { SKY_9 } | GLOW,
            );
            if hot {
                f.lamp(x, y, 6, 70);
            }
            prev = (x, y);
        }
        for (x, y) in [(x0, y0), prev] {
            f.rect(x - 2, y - 2, 5, 5, BLUE_15);
            f.rect(x - 1, y - 1, 3, 3, SKY_9 | GLOW);
            f.set(x, y, WHITE_3 | GLOW);
            f.lamp(x, y, 9, 180);
        }
    }
    for (i, island) in layout.islands.iter().take(3).enumerate() {
        let p = smooth(span(at, 0.83 + i as f32 * 0.024, 0.93 + i as f32 * 0.022));
        if p > 0. {
            let from = [0.12, 0., -0.02][i];
            let to = [-0.32, 0.31, -0.36][i];
            let x = island.x + (island.width() as f32 * (from + (to - from) * p)).round() as i32;
            let y = island.grass();
            let action = if p < 0.98 { Act::Walk } else { Act::Wave };
            let draw = if island.size == 8 && island.width() >= 40 {
                person
            } else {
                person_small
            };
            blocks::shadow(f, x - 3, y, 6, island.size);
            draw(
                f,
                &Person::nth([0, 1, 3][i]),
                action,
                t + i as f32 * 0.5,
                x,
                y,
                if p < 0.98 { to < from } else { i == 0 },
            );
            f.lamp(x, y - 5, 10, 110);
        }
    }
}

/// The boat slips out from behind the gate's footing, then turns towards
/// the viewer. Draw it behind the gate until the stern has cleared the rock.
pub(super) fn launch(f: &mut Frame, layout: &Layout, at: f32, t: f32, water: &Sea) {
    let gate = layout.islands[0];
    let arena = layout.islands[2];
    let tower = layout.islands[1];
    let launch = smooth(span(at, 0.83, TURN));
    let sail = smooth(span(at, TURN, 1.));
    let pier = gate.left() - 13;
    let destination = (arena.left() + arena.width() + tower.left()) / 2;
    let x = gate.x
        + ((pier - gate.x) as f32 * launch + (destination - pier) as f32 * sail).round() as i32;
    let y = gate.water - 3 + ((layout.cut - gate.water - 2) as f32 * sail).round() as i32;
    let kind = u32::from(f.w() >= 240 && f.h() >= 142);
    if sail > 0. {
        sea::wake(f, x + 10, y, -1, t);
    }
    boat(f, kind, t, x, y, true);
    if at >= TURN {
        let height = if kind == 1 { 26 } else { 14 };
        water.reflect(f, Rect::new(x - 12, y - height, 24, height), sky::BLUE, t);
        sea::foam(f, x, y, 10, t);
    }
}

pub(super) const TURN: f32 = 0.91;
