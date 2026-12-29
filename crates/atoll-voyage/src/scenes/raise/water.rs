//! An island first pushes up a lens of water. Its rim splits into two
//! breakers, then short curtains pour down the sides of the rising stone.

use atoll_tide::{
    Frame, GLOW, Rng,
    ease::{smooth, span, wave},
    ink::*,
};

use super::layout::Island;
use crate::world::{fx, sea};

pub(super) fn surface(f: &mut Frame, island: Island, cut: i32, time: f32) {
    let p = island.phase;
    let x = island.x;
    let y = island.water;
    let w = island.width();
    let t = time + x as f32 * 0.041;
    if p <= 0. {
        return;
    }
    let peak = smooth(span(p, 0., 0.22));
    let surge = peak * (1. - smooth(span(p, 0.24, 0.4)));
    let radius = (w as f32 * (0.25 + 0.23 * peak) * smooth(span(p, 0., 0.12))) as i32;
    if surge > 0. && radius > 0 {
        dome(f, island, radius, surge, t);
    }
    let reflection = if island.far() {
        (cut - y) / 2
    } else {
        cut - y - 1
    };
    let pour = smooth(span(p, 0.24, 0.36)) * (1. - smooth(span(p, 0.56, 0.9)));
    if pour > 0. {
        falls(f, island, reflection, t);
    }
    let burst = smooth(span(p, 0.10, 0.25)) * (1. - smooth(span(p, 0.32, 0.59)));
    if burst > 0. {
        jets(f, island, t, burst);
    }
    let churn = (peak * (1. - smooth(span(p, 0.26, 0.44))) + pour).min(1.0);
    if churn > 0. {
        let width = if p < 0.24 { radius } else { w / 2 };
        froth(f, x, y, width, churn, t);
        sea::shine(
            f,
            x,
            y + 1,
            (width as f32 * 0.34 * churn) as i32,
            reflection,
            SKY_9,
            t,
        );
    }
    if p >= 0.33 {
        sea::foam(f, x, y, w / 2, t);
        for offset in [0.33, 0.51, 0.67] {
            let age = span(p, offset, offset + 0.33);
            if age > 0. && age < 1. {
                fx::ring(f, x, y + 1, w * 4 / 5, age, SKY_9 | GLOW);
            }
        }
    }
}

fn dome(f: &mut Frame, island: Island, radius: i32, surge: f32, t: f32) {
    let s = island.size;
    let cols = island.plan.columns();
    let y = island.water;
    // Let the entire staircase move through the surface as one piece.
    // Only the bottom row is ever clipped by the waves.
    let rows = ((cols + 1) / 3).max(2);
    let height = ((rows * s) as f32 * surge).round() as i32;
    let gleam = ((wave(t, 3.2) + 1.) * 1.5).round() as i32;
    for col in 0..cols {
        let x = island.left() + col * s;
        if (x + s / 2 - island.x).abs() > radius {
            continue;
        }
        let edge = (col + 1).min(cols - col);
        let roof = y - height + (rows - edge).max(0) * s;
        for yy in (roof..y).step_by(s as usize) {
            let visible = (y - yy).min(s);
            let surface = yy == roof;
            // A slant of light refracts through successive square steps.
            let depth = (yy - roof) / s;
            let c = match (depth, col < cols / 2) {
                (0, true) => SKY_8,
                (0, false) => BLUE_18,
                (1, true) => BLUE_18,
                (_, true) | (1, false) => BLUE_15,
                _ => BLUE_12,
            };
            f.rect(x, yy, s, visible, c);
            f.rect(
                x + s - 1,
                yy + 1,
                1,
                visible - 1,
                if surface { BLUE_17 } else { BLUE_11 },
            );
            f.rect(
                x,
                yy + visible - 1,
                s - 1,
                1,
                if surface { BLUE_15 } else { BLUE_10 },
            );
            if surface {
                f.rect(x, yy, s, 2.min(visible), TEAL_3 | GLOW);
                f.rect(x, yy, s, 1, SKY_10 | GLOW);
                if col == cols / 3 && visible > s / 2 + 1 {
                    f.rect(x, yy + 1, s - 1, s / 2 + 1, SKY_10 | GLOW);
                    f.rect(x + gleam / 2, yy + 1, s / 2, s / 2, WHITE_3 | GLOW);
                    f.lamp(x + s / 2, yy, s * 2, 170);
                } else if col == cols / 3 + 1 && visible > 2 {
                    f.rect(x, yy + 1, s / 2, 2, SKY_10 | GLOW);
                }
                if edge <= rows {
                    let u = if col < cols / 2 { x } else { x + s - 2 };
                    f.rect(u, yy, 2, visible, SKY_9 | GLOW);
                }
            } else if visible >= 4 {
                let v = ((wave(t + col as f32, 2.4) + 1.) * 1.5) as i32;
                let v = v.min(visible - 3);
                let fleck = if col + depth == cols / 3 + 1 {
                    SKY_9
                } else {
                    BLUE_19
                };
                f.rect(x + 1, yy + v, s / 2, 1, fleck);
                if fleck == SKY_9 {
                    f.rect(x + 2, yy + v + 1, 2, 2, SKY_10 | GLOW);
                }
            }
        }
    }
}

fn falls(f: &mut Frame, island: Island, reflection: i32, t: f32) {
    let s = island.size;
    let y = island.water;
    let crest = island.grass();
    let cols = island.plan.columns();
    // Only whole lips release water. The shorter streams break into drops first.
    let lips = [0, cols - 1, cols / 2, 2];
    let count = if cols >= 10 {
        4
    } else if cols >= 6 {
        3
    } else {
        2
    };
    for (n, &col) in lips[..count].iter().enumerate() {
        let stop = [0.90, 0.76, 0.68, 0.72][n];
        let delay = n as f32 * 0.013;
        let flow = smooth(span(island.phase, 0.24 + delay, 0.36 + delay))
            * (1. - smooth(span(island.phase, stop - 0.22, stop)));
        if flow <= 0. {
            continue;
        }
        let x = island.left() + s * col;
        let depth = (y - crest).max(0);
        if depth == 0 || flow < 0.04 {
            continue;
        }
        // A curtain thins into separate strands at its own lip. Let the
        // last beads accelerate all the way from the grass to the foam.
        if flow < 0.72 {
            drops(f, x, crest, s, depth, flow, t + n as f32);
        } else {
            column(f, x, crest, s, depth, t + n as f32);
        }
        f.lamp(x + s / 2, crest, s + 2, (150. * flow) as u8);
        froth(f, x + s / 2, y, s / 2 + 2, flow, t + n as f32);
        sea::shine(
            f,
            x + s / 2,
            y + 1,
            (flow * (s / 2 + 1) as f32).round() as i32,
            reflection,
            SKY_9,
            t,
        );
    }
}

fn drops(f: &mut Frame, x: i32, crest: i32, s: i32, depth: i32, flow: f32, t: f32) {
    let strands = (flow * s as f32).ceil() as i32;
    for i in 0..strands {
        let u = (s / 2 + i * 3) % (s - 1);
        let length = (flow * (1. + wave(t + i as f32, 1.4)) * depth as f32 * 0.55) as i32;
        f.rect(
            x + u,
            crest,
            1,
            length,
            if i % 2 == 0 { SKY_9 } else { SKY_8 },
        );
        for j in 0..2 {
            let p = (t * (1.23 + i as f32 * 0.036) + i as f32 * 0.37 + j as f32 * 0.5).fract();
            let y = crest + length + (p * p * (depth - length) as f32) as i32;
            let edge = if i % 2 == 0 && p > 0.38 { 2 } else { 1 };
            f.rect(x + u, y, edge, edge, SKY_10 | GLOW);
        }
    }
}

fn column(f: &mut Frame, x: i32, start: i32, s: i32, depth: i32, t: f32) {
    f.rect(x, start, s, depth, SKY_8);
    f.rect(x, start, s / 2, depth, SKY_9 | GLOW);
    f.rect(x, start, 1, depth, SKY_10 | GLOW);
    f.rect(x + s - 1, start, 1, depth, BLUE_18);
    for lane in 0..3 {
        let speed = 26. + 7. * lane as f32;
        let shift = lane as f32 * 5.;
        let offset = (t * speed + shift).rem_euclid(17.) as i32;
        for dy in (offset..depth).step_by(17) {
            f.rect(
                x + lane * s / 3,
                start + dy,
                if lane == 1 && s == 8 { 2 } else { 1 },
                (depth - dy).min(2 + dy / 8),
                SKY_10 | GLOW,
            );
        }
    }
    f.rect(x - 1, start, s + 2, 2, SKY_9 | GLOW);
    f.rect(x - 1, start, s, 1, WHITE_3 | GLOW);
}

fn froth(f: &mut Frame, x: i32, y: i32, width: i32, amount: f32, t: f32) {
    let mut rng = Rng::new(x as u32 + 938);
    for _ in 0..(width as f32 * 2. * amount).round() as i32 {
        let dx = rng.range(-width - 4, width + 5);
        let rise = (rng.unit() + t * 1.83).fract();
        let h = (rng.unit() * 7. * amount * (4. * rise * (1. - rise))) as i32;
        let edge = dx.abs() > width - 4;
        let r = if edge { h } else { h / 2 };
        f.rect(x + dx, y - r, 2, r + 1, SKY_9 | GLOW);
        f.rect(x + dx, y - r, 2, if r > 1 { 2 } else { 1 }, WHITE_3 | GLOW);
    }
}

fn jets(f: &mut Frame, island: Island, t: f32, burst: f32) {
    let mut rng = Rng::new(319);
    for dir in [-1, 1] {
        for i in 0..(island.width() / 3).clamp(9, 30) {
            let p = (t * (1. + rng.unit() * 0.7) + rng.unit()).fract();
            let peak = burst * (0.04 + rng.unit() * 0.33);
            let dx = island.width() as f32 * (0.34 + p * (0.12 + rng.unit() * 0.26));
            let dy = island.width() as f32 * peak * 4. * p * (1. - p);
            let xx = island.x + dir * dx.round() as i32;
            let yy = island.water - dy.round() as i32;
            let r = if p < 0.45 || i % 4 == 0 { 2 } else { 1 };
            f.rect(
                xx,
                yy,
                r,
                r,
                if i % 3 == 0 { WHITE_3 } else { SKY_9 } | GLOW,
            );
            if r == 2 {
                f.set(xx, yy, WHITE_3 | GLOW);
            }
        }
    }
}

/// Below the meniscus the waves turn into a few slowly shifting shafts.
pub(super) fn depths(f: &mut Frame, cut: i32, t: f32) {
    let h = f.h() - cut;
    f.rect(0, cut, f.w(), h, BLUE_5);
    // The thin lit layer at the top echoes the moving face of the water.
    f.rect(0, cut, f.w(), (h / 7).min(7), BLUE_8);
    for i in 0..f.w() / 16 {
        let p = wave(t + i as f32 * 1.77, 4.1);
        let x = i * 16 + (4. * p) as i32;
        let w = 5 + (p * 5.) as i32;
        f.rect(x, cut + 1, w, 1, BLUE_14);
        f.rect(x + 4, cut + (h / 7).min(7), 12 - w, 1, BLUE_8);
    }
    for v in 0..h {
        let y = cut + v;
        let amount = 1. - v as f32 / h as f32;
        let drift = (t * 0.53 + v as f32 * 0.04).sin();
        for (u, width) in [(0.51, 11), (0.62, 5), (0.70, 24), (0.89, 16), (0.97, 4)] {
            let x = (f.w() as f32 * u + 3. * drift) as i32 - v / 4;
            let strength = (125. * amount * amount) as u8;
            for dx in 0..width {
                f.light(x + dx, y, strength);
            }
        }
    }
    let mut rng = Rng::new(7820);
    for _ in 0..f.w() / 9 {
        let x = rng.range(0, f.w());
        let y = cut
            + (rng.unit().mul_add(h as f32, -t * (1. + rng.unit() * 2.))).rem_euclid(h as f32)
                as i32;
        f.set(
            x,
            y,
            if (t + x as f32).sin() > 0.8 {
                BLUE_14
            } else {
                BLUE_8
            },
        );
    }
}
