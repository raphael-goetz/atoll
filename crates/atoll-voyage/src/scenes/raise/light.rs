//! Glass, lamps and the reflected paths directly below them.

use atoll_tide::{Frame, GLOW, ease::wave, ink::*};

use super::layout::{Island, Place::*};
use crate::world::sea;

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
    let width = if island.far() {
        0.40
    } else if island.width() < 48 {
        0.52
    } else {
        0.78
    };
    let size = (island.size as f32 * width * island.light()).round() as i32;
    if size == 0 {
        return;
    }
    if island.place == Gate
        && let Some((first, last)) = island
            .plan
            .roof
            .iter()
            .find_map(|r| r.find('P').zip(r.rfind('P')))
    {
        let center = island.left() + (first + last + 1) as i32 * island.size / 2;
        sea::shine(f, center, y, size, length, SKY_9, t);
    }
    sea::shine(f, light_source(island).0, y, size, length, GOLD_2, t);
}

/// Paint the rotating shaft before the cliffs to let each silhouette block it.
/// Project a fixed-length ray onto the horizon. Its apparent length contracts
/// to the width of the glass as the lamp faces the viewer.
pub(super) fn beacon(f: &mut Frame, tower: Island, t: f32) {
    if !tower.lit() {
        return;
    }
    let (x, y) = light_source(tower);
    let sweep = wave(t + 3., 9.5);
    let reach = f.w().min(440) as f32 * 0.36 * sweep.abs() * tower.light();
    let dir = if sweep > 0. { 1 } else { -1 };
    let step = (tower.size / 2).max(2);
    let rise = wave(t + 0.625, 9.5) * 0.12;
    let length = reach.round() as i32;
    for d in (0..length).step_by(step as usize) {
        let start = if dir > 0 { x + d } else { x - d - step };
        let row = y + (rise * d as f32).round() as i32;
        let width = 1 + d / 16;
        let band = (d * 6 / length) as usize;
        let ink = [
            WOOD_8, VIOLET_19, VIOLET_17, INDIGO_14, INDIGO_13, INDIGO_12,
        ][band];
        f.rect(start, row - width, step, width * 2, ink);
        if band < 3 {
            f.rect(start, row, step, 1, GOLD_3 | GLOW);
        }
    }
}

/// Cast the square glow before drawing the lantern frame and the timber post.
/// The light falls on the grass at the foot of the gate.
pub(super) fn local(f: &mut Frame, island: Island, t: f32) {
    if island.far() || !island.lit() {
        return;
    }
    let (x, y) = light_source(island);
    let s = island.size;
    let pulse = 0.91 + 0.08 * wave(t + x as f32, 2.7);
    let power = island.light() * pulse;
    f.lamp(x, y, s * 3, (power * 255.) as u8);
    if island.place == Gate {
        let r = (power * (s + 1) as f32).round() as i32;
        let ground = island.grass();
        for (extent, ink) in [(r, VIOLET_6), (r * 3 / 4, PINK_5), (r / 2, ORANGE_3)] {
            let height = extent + extent.min(ground - y);
            f.rect(x - extent, y - extent, 2 * extent, height, ink);
        }
        f.lamp(x, ground, s * 2, (power * 208.) as u8);
        f.rect(x - r / 2, ground, r, 1, LEAF_8 | GLOW);
    }
}
