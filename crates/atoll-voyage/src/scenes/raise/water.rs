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
    let peak = smooth(span(p, 0., 0.24));
    let surge = peak * (1. - smooth(span(p, 0.24, 0.4)));
    let radius = (w as f32 * (0.25 + 0.23 * peak) * smooth(span(p, 0., 0.12))) as i32;
    if surge > 0. && radius > 0 {
        let h = (w as f32 * 0.34 * surge).round() as i32;
        dome(f, x, y, radius, h, t);
    }
    let pour = smooth(span(p, 0.24, 0.36)) * (1. - smooth(span(p, 0.56, 0.9)));
    if pour > 0. {
        falls(f, island, cut, t, pour);
    }
    let burst = smooth(span(p, 0.11, 0.3)) * (1. - smooth(span(p, 0.32, 0.59)));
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
            cut - y - 1,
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

fn dome(f: &mut Frame, x: i32, y: i32, radius: i32, height: i32, t: f32) {
    if height < 1 {
        return;
    }
    let r = radius as f32;
    for dx in -radius..=radius {
        let u = dx as f32 / r;
        let edge = (1. - u * u).sqrt();
        let top = y - (height as f32 * edge).round() as i32;
        let xx = x + dx;
        let wobble = (t * 2.4 + dx as f32 * 0.26).sin();
        for yy in top..y {
            let v = (y - yy) as f32 / height as f32;
            let caustic = (u + v * 0.62 + wobble * 0.06) * 3.5;
            let color = if yy == top {
                SKY_10 | GLOW
            } else if yy < top + 2 {
                TEAL_3 | GLOW
            } else if (u + 0.40).powi(2) * 23. + (v - 0.69 - u * 0.24).powi(2) * 45. < 1.0 {
                WHITE_3 | GLOW
            } else if (u + 0.43).powi(2) * 9. + (v - 0.66 - u * 0.16).powi(2) * 17. < 1. {
                SKY_9 | GLOW
            } else if v > 0.69 + u * 0.5 {
                SKY_8 | GLOW
            } else if caustic.fract().abs() < 0.27 && v < 0.47 * (1. - u.abs()) {
                BLUE_18
            } else if v > 0.32 + u * 0.48 {
                BLUE_19
            } else if u > 0.16 {
                BLUE_10
            } else {
                BLUE_15
            };
            f.set(xx, yy, color);
        }
    }
    let glint = (wave(t, 3.2) * 2.) as i32;
    f.rect(
        x - radius / 3 + glint,
        y - height,
        radius / 3,
        1,
        WHITE_3 | GLOW,
    );
    f.lamp(x - radius / 3, y - height * 2 / 3, radius / 2, 140);
}

fn falls(f: &mut Frame, island: Island, cut: i32, t: f32, amount: f32) {
    let w = island.width();
    let y = island.water;
    let crest = island.grass();
    let mut rng = Rng::new(island.x as u32 + 47);
    for (n, position) in [12, 31, 64, 86].into_iter().enumerate() {
        let x = island.x + w * (position - 50) / 100;
        let width = ((w as f32 * [0.18, 0.065, 0.15, 0.085][n]) * amount).round() as i32;
        if width < 1 {
            continue;
        }
        let start = crest - 1 + (rng.unit() * 2.) as i32;
        let height = (y - start).max(1);
        for dx in 0..width {
            let u = dx as f32 / width as f32;
            let speed = 26. + rng.unit() * 27.;
            let shift = rng.unit() * 14.;
            let xx = x - width / 2 + dx;
            let end = if dx == 0 || dx == width - 1 {
                y - (height as f32 * (1. - amount) * rng.unit()) as i32
            } else {
                y
            };
            for yy in start..end {
                let v = (yy - start) as f32;
                // Streaks accelerate as they clear the lip.
                let stripe = (7. * (v + 1.).sqrt() + shift - t * speed).rem_euclid(19.);
                let color = if v < 1. || stripe < 1.8 {
                    SKY_10 | GLOW
                } else if u < 0.22 || stripe < 4.5 {
                    TEAL_3 | GLOW
                } else if u < 0.65 {
                    SKY_9
                } else if u < 0.85 {
                    SKY_8
                } else {
                    BLUE_18
                };
                f.set(xx, yy, color);
            }
        }
        f.rect(x - width / 2 - 2, start, width + 4, 1, SKY_10 | GLOW);
        froth(f, x, y, width / 2 + 3, amount, t + n as f32);
        sea::shine(f, x, y + 1, width / 2 + 1, cut - y - 1, SKY_9, t);
    }
}

fn froth(f: &mut Frame, x: i32, y: i32, width: i32, amount: f32, t: f32) {
    let mut rng = Rng::new(x as u32 + 938);
    for _ in 0..width * 2 {
        let dx = rng.range(-width - 4, width + 5);
        let rise = (rng.unit() + t * 1.83).fract();
        let h = (rng.unit() * 5. * amount * (4. * rise * (1. - rise))) as i32;
        let edge = dx.abs() > width - 4;
        let r = if edge { h } else { h / 2 };
        f.rect(x + dx, y - r, 2, r + 1, SKY_9 | GLOW);
        f.rect(x + dx, y - r, 2, 1, WHITE_3 | GLOW);
    }
}

fn jets(f: &mut Frame, island: Island, t: f32, burst: f32) {
    let mut rng = Rng::new(319);
    for dir in [-1, 1] {
        for _ in 0..30 {
            let p = (t * (1. + rng.unit() * 0.7) + rng.unit()).fract();
            let peak = burst * (0.04 + rng.unit() * 0.33);
            let dx = island.width() as f32 * (0.34 + p * (0.12 + rng.unit() * 0.26));
            let dy = island.width() as f32 * peak * 4. * p * (1. - p);
            let xx = island.x + dir * dx.round() as i32;
            let yy = island.water - dy.round() as i32;
            if p < 0.43 {
                f.line(xx, yy, xx - dir, yy + (peak * 15.) as i32, SKY_9 | GLOW);
            }
            f.set(xx, yy, WHITE_3 | GLOW);
        }
    }
}

/// Below the meniscus the waves turn into a few slowly shifting shafts.
pub(super) fn depths(f: &mut Frame, cut: i32, t: f32) {
    let h = f.h() - cut;
    f.rect(0, cut, f.w(), h, BLUE_5);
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
