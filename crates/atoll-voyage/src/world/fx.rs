//! A fixed pool for small bursts. New particles replace the oldest slots.
//! Advance once per simulation step, then draw over the finished scenery.
//! For scrubbable splashes, use the stateless ring instead of storing an event.
//!
//! ```
//! use atoll_voyage::world::fx::{Kind, Particles};
//! let mut mist = Particles::default();
//! mist.burst(Kind::Spray, 21, 52, 8);
//! mist.step(0.05);
//! mist.draw(&mut atoll_tide::Frame::new(120, 90));
//! ```

use atoll_tide::{Frame, GLOW, Ink, Rng, ink::*};

/// The movement and drawing recipe for a particle.
#[derive(Clone, Copy, Default)]
pub enum Kind {
    /// Heavy drops with a falling tail.
    #[default]
    Drop,
    /// Fine foam that fans out to either side.
    Spray,
    /// Buoyant air with a highlight on one side.
    Bubble,
    /// Incandescent chips that cool as they fall.
    Spark,
    /// Small suspended motes for a light shaft.
    Dust,
    /// A growing puff of chimney smoke.
    Smoke,
    /// Tumbling slips of colored paper.
    Confetti,
    /// Fluttering foliage.
    Leaf,
    /// Drifting points of light with independent pulses.
    Firefly,
    /// A small expanding splash at the surface.
    Ring,
}

#[derive(Clone, Copy, Default)]
struct Particle {
    kind: Kind,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    age: f32,
    life: f32,
    phase: f32,
    color: Ink,
}

/// A reusable emitter. The simulation and drawing paths never allocate.
pub struct Particles {
    pool: [Particle; 96],
    slot: usize,
    rng: Rng,
}

impl Default for Particles {
    fn default() -> Self {
        Self {
            pool: [Particle::default(); 96],
            slot: 0,
            rng: Rng::new(1123),
        }
    }
}

impl Particles {
    /// Emit up to one pool's worth of particles at a point in frame pixels.
    pub fn burst(&mut self, kind: Kind, x: i32, y: i32, count: usize) {
        use Kind::*;
        // Lateral speed range, initial vertical speed, lifetime, color choices.
        let (spread, rise, seconds, colors) = match kind {
            Drop => (20., 39., 0.72, [SKY_9, BLUE_19, SKY_10]),
            Spray => (44., 29., 0.48, [SKY_10, WHITE_3, TEAL_3]),
            Bubble => (4., 19., 2.4, [SKY_8, SKY_9, BLUE_19]),
            Spark => (38., 48., 0.66, [GOLD_2, ORANGE_3, RED_8]),
            Dust => (4., 3., 3.2, [WOOD_8, GOLD_3, PINK_11]),
            Smoke => (2., 11., 2.8, [VIOLET_16, VIOLET_17, PINK_10]),
            Confetti => (32., 41., 1.8, [TEAL_3, RED_7, GOLD_2]),
            Leaf => (8., 4., 3.6, [LEAF_4, LEAF_6, LEAF_7]),
            Firefly => (9., 3., 4.7, [LEAF_8, GOLD_2, GOLD_3]),
            Ring => (0., 0., 0.92, [SKY_10, SKY_9, TEAL_3]),
        };
        for _ in 0..count.min(self.pool.len()) {
            self.pool[self.slot] = Particle {
                kind,
                x: x as f32,
                y: y as f32,
                vx: spread * (self.rng.unit() * 2.0 - 1.0),
                vy: -rise * (0.55 + self.rng.unit() * 0.8),
                age: 0.,
                life: seconds * (0.75 + self.rng.unit() * 0.5),
                phase: self.rng.unit() * std::f32::consts::TAU,
                color: colors[self.rng.range(0, 3) as usize],
            };
            self.slot = (self.slot + 1) % self.pool.len();
        }
    }

    /// Advance the pool by elapsed seconds.
    pub fn step(&mut self, dt: f32) {
        for p in &mut self.pool {
            if p.age < p.life {
                p.age += dt.max(0.);
            }
        }
    }

    /// Paint live particles, preserving their state for a repeated draw.
    pub fn draw(&self, frame: &mut Frame) {
        for p in &self.pool {
            if p.age < p.life {
                p.paint(frame);
            }
        }
    }
}

impl Particle {
    fn paint(&self, f: &mut Frame) {
        use Kind::*;
        let t = self.age;
        let progress = t / self.life;
        let (gravity, drift, frequency) = match self.kind {
            Drop | Spray => (118., 0., 0.),
            Spark => (96., 0., 0.),
            Bubble => (0., 1.7, 5.),
            Smoke => (0., 2., 2.),
            Confetti => (68., 3., 9.),
            Leaf => (7., 6., 4.),
            Dust | Firefly => (0., 3., 2.),
            Ring => (0., 0., 0.),
        };
        let wave = (t * frequency + self.phase).sin();
        let x = (self.x + self.vx * t + drift * wave).round() as i32;
        let y = (self.y + (self.vy + gravity * t * 0.5) * t).round() as i32;
        let color = self.color;
        match self.kind {
            Drop => {
                if self.vy + gravity * t > 11. {
                    f.set(x, y - 1, SKY_8);
                }
                f.set(x, y, color | GLOW);
            }
            Spray => {
                let edge = if progress < 0.6 && self.phase < 3.2 {
                    2
                } else {
                    1
                };
                f.rect(x, y, edge, edge, color | GLOW);
            }
            Bubble => bubble(f, x, y, if progress > 0.45 { 2 } else { 1 }, color),
            Spark => {
                f.set(x, y, if progress < 0.22 { WHITE_2 } else { color } | GLOW);
                if progress < 0.6 {
                    f.lamp(x, y, 4, 125);
                }
            }
            Smoke => {
                let r = (progress * 3.5) as i32 + 1;
                f.rect(x - r, y - r, 2 * r, 2 * r, color);
                f.rect(x - r, y - r, r, r, VIOLET_19);
                if progress > 0.78 {
                    f.rect(x + r + 1, y - 2, 2, 2, color);
                }
            }
            Dust | Firefly => {
                let glow = (t * 4.1 + self.phase).sin();
                if glow > -0.75 {
                    f.set(x, y, if glow > 0.4 { color | GLOW } else { WOOD_5 });
                    if matches!(self.kind, Firefly) {
                        f.lamp(x, y, 6, (96. * (1. + glow)) as u8);
                    }
                }
            }
            Confetti | Leaf => {
                f.line(
                    x - 1,
                    y,
                    x + (wave * 1.5) as i32,
                    y + wave.signum() as i32,
                    color,
                );
                f.set(
                    x,
                    y,
                    if matches!(self.kind, Leaf) {
                        LEAF_7
                    } else {
                        color | GLOW
                    },
                );
            }
            Ring => ring(f, x, y, 20, progress, color),
        }
    }
}

/// A hollow air bead, lit on the upper left. Use radius 0, 1 or 2.
pub fn bubble(frame: &mut Frame, x: i32, y: i32, radius: i32, color: Ink) {
    if radius <= 0 {
        frame.set(x, y, color);
        return;
    }
    let r = radius.min(2);
    let extent = r * 2 - 1;
    frame.rect(x - r + 1, y - r, extent, 1, color);
    frame.rect(x - r, y - r + 1, 1, extent, color);
    frame.rect(x - r + 1, y + r, extent, 1, BLUE_15);
    frame.rect(x + r, y - r + 1, 1, extent, SKY_6);
    frame.set(x - r + 1, y - r, SKY_10 | GLOW);
}

/// Expanding ellipse with a broken rim. Age runs from birth (0) to gone (1).
pub fn ring(frame: &mut Frame, x: i32, y: i32, radius: i32, age: f32, ink: Ink) {
    if !(0.0..1.0).contains(&age) || radius < 1 {
        return;
    }
    let r = (radius as f32 * age * (1.55 - 0.55 * age)).round().max(1.0) as i32;
    let height = (r as f32 * 0.18).max(1.0);
    for dx in -r..=r {
        let v = dx as f32 / r as f32;
        let dy = (height * (1. - v * v).sqrt()).round() as i32;
        // The glancing sides break into longer moving arcs as the ring fades.
        if (dx * 7 / r + 2).rem_euclid(5) as f32 >= age * 5. - 1. {
            frame.set(x + dx, y + dy, ink);
        }
        if (dx * 9 / r + 1).rem_euclid(7) as f32 >= age * 7. {
            frame.set(x + dx, y - dy, ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_emitter_recycles_then_goes_quiet() {
        let mut particles = Particles::default();
        let mut f = Frame::new(110, 80);
        particles.burst(Kind::Smoke, 8, 8, 1);
        particles.burst(Kind::Spray, 55, 40, usize::MAX);
        particles.draw(&mut f);
        assert_eq!(f.get(8, 8), 0);
        assert_ne!(f.get(55, 40) & GLOW, 0);
        particles.step(1.);
        f.clear(0);
        particles.draw(&mut f);
        assert!((0..f.h()).all(|y| f.row(y).iter().all(|&ink| ink == 0)));
        particles.burst(Kind::Spark, 8, 8, 1);
        particles.draw(&mut f);
        assert_eq!(f.get(8, 8), WHITE_2 | GLOW);
    }
}
