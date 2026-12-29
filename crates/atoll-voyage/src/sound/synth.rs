//! Oscillators and articulation. Phases are in turns, rates in turns per sample.

use super::{BAR, HZ};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    Pad,
    Strings,
    Bass,
    Glass,
    Pipe,
    BoxBell,
    Flute,
    Whale,
    WhaleReply,
    Reed,
    Waltz,
    Kick,
    Rim,
    Brush,
}

// Parabolic sine with a small correction. Keep modulation and oscillators
// inexpensive on wasm, where a trig call is implemented in software.
pub(super) fn sine(turns: f32) -> f32 {
    let x = turns - turns.floor() - 0.5;
    let y = x * (16.0 * x.abs() - 8.0);
    y + 0.225 * (y.abs() * y - y)
}

pub(super) fn step(phase: &mut f32, delta: f32) -> f32 {
    *phase += delta;
    *phase -= phase.floor();
    *phase
}

pub(super) fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(super) fn noise(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed as i32 as f32 / 2_147_483_648.0
}

// Polynomial band-limited step at both edges. Subtract the pulse's
// mean so changing its duty cycle doesn't move the speaker cone.
fn pulse(phase: f32, d: f32, width: f32) -> f32 {
    let blep = |p: f32| {
        if p < d {
            -(p / d - 1.0).powi(2)
        } else if p > 1.0 - d {
            ((p - 1.0) / d + 1.0).powi(2)
        } else {
            0.0
        }
    };
    let other = phase - width;
    let raw = if other < 0.0 { 2.0 } else { 0.0 };
    raw - 2.0 * width + blep(phase) - blep(other - other.floor())
}

// Integrating the step correction gives a cubic ramp correction (polyBLAMP)
// at each change of slope, without the drift of a running integrator.
fn triangle(phase: f32, d: f32) -> f32 {
    let ramp = |dist: f32| {
        if dist < d {
            (d * (4.0 / 3.0)) * (1.0 - dist / d).powi(3)
        } else {
            0.0
        }
    };
    let distance = (phase - 0.5).abs();
    1.0 - 4.0 * distance - ramp(distance) + ramp(0.5 - distance)
}

pub(super) struct Voice {
    pub(super) part: Part,
    pub(super) pan: f32,
    age: u32,
    length: u32,
    attack: f32,
    release: f32,
    amplitude: f32,
    decay: f32,
    phase: f32,
    second: f32,
    delta: f32,
    seed: u32,
    filter: f32,
}

// Twelve equal-tempered notes at MIDI octave -1. Scaling by powers of
// two is exact and avoids shipping an exponential function in the synth.
pub(super) fn frequency(pitch: u8) -> f32 {
    const OCTAVE: [f32; 12] = [
        8.175_799, 8.661_957, 9.177_024, 9.722_719, 10.300_861, 10.913_383, 11.562_326, 12.249_857,
        12.978_272, 13.75, 14.567_618, 15.433_853,
    ];
    OCTAVE[usize::from(pitch % 12)] * (1_u32 << (pitch / 12)) as f32
}

impl Voice {
    pub(super) fn new(part: Part, pitch: u8, ticks: u8, weight: f32, pan: f32, frame: u32) -> Self {
        use Part::*;
        // Level, attack in seconds, release in seconds, exponential decay rate.
        let (level, attack, release, decay): (f32, f32, f32, f32) = match part {
            Pad => (0.047, 0.37, 0.52, 0.07),
            Strings => (0.094, 0.004, 0.11, 3.2),
            Bass => (0.085, 0.025, 0.19, 0.85),
            Glass => (0.063, 0.016, 0.29, 1.65),
            Pipe => (0.061, 0.013, 0.049, 0.85),
            BoxBell => (0.078, 0.003, 0.14, 3.55),
            Flute => (0.076, 0.06, 0.087, 0.28),
            Whale | WhaleReply => (0.092, 0.97, 1.4, 0.08),
            Reed => (0.061, 0.04, 0.066, 0.55),
            Waltz => (0.085, 0.02, 0.074, 1.6),
            Kick => (0.14, 0.003, 0.07, 15.0),
            Rim => (0.097, 0.0015, 0.05, 24.0),
            Brush => (0.05, 0.006, 0.05, 21.0),
        };
        let loss = decay / HZ;
        Self {
            part,
            pan,
            age: 0,
            length: BAR * u32::from(ticks) / 48,
            attack: (attack * HZ).recip(),
            release: (release * HZ).recip(),
            amplitude: weight * level,
            // exp(-loss) through second order. Even the rim loses less
            // than 0.00055 per sample, so the omitted terms are below 3e-11.
            decay: 1.0 - loss * (1.0 - 0.5 * loss),
            phase: 0.0,
            second: 0.0,
            delta: frequency(pitch) / HZ,
            // Different grains on repeated strokes, identical on replay.
            seed: 793_481 + u32::from(pitch) * 7231 + frame,
            filter: 0.0,
        }
    }

    pub(super) fn done(&self) -> bool {
        self.age >= self.length
    }

    pub(super) fn sample(&mut self) -> f32 {
        use Part::*;
        let t = self.age as f32 / HZ;
        let env = smooth(self.age as f32 * self.attack)
            * smooth(self.length.saturating_sub(self.age) as f32 * self.release);
        let mut d = self.delta;
        match self.part {
            Flute | Reed => {
                d *= 1.0 + 0.0035 * sine(t * 5.2) * smooth(t * 3.0)
                    - 0.012 * (1.0 - smooth(t * 17.0))
            }
            Whale | WhaleReply => {
                // A low call across the hull, then a smaller, falling answer.
                let glide = if self.part == Whale {
                    0.75 + 0.26 * smooth(t * 0.6) - 0.15 * smooth((t - 2.3) * 0.55)
                } else {
                    1.03 - 0.28 * smooth(t * 0.38) + 0.09 * smooth((t - 2.7) * 0.85)
                };
                d *= glide + 0.007 * sine(t * 2.3);
            }
            Kick => d *= 0.82 + 1.45 * (1.0 - smooth(t * 15.0)),
            // The string is briefly sharp just as it slips off the finger.
            Strings => d *= 1.0 + 0.005 * (1.0 - smooth(t * 19.0)),
            _ => {}
        }
        let p = step(&mut self.phase, d);
        let tone = match self.part {
            Pad => 0.64 * triangle(p, d) + 0.36 * triangle(step(&mut self.second, d * 1.003), d),
            Bass => 0.8 * sine(p) + 0.2 * sine(2.0 * p),
            Strings => {
                let pick = (1.0 - smooth(t * 6.0)) * 0.12;
                let octave = 0.11 + 0.19 * (1.0 - smooth(t * 2.7));
                0.79 * sine(p)
                    + octave * sine(p * 2.0)
                    + pick
                        * (sine(step(&mut self.second, 3.004 * d)) + 0.12 * noise(&mut self.seed))
            }
            Glass | BoxBell => {
                let (ratio, index) = if self.part == Glass {
                    (2.01, 0.085)
                } else {
                    (3.52, 0.065)
                };
                let modulation = sine(step(&mut self.second, d * ratio));
                sine(p + modulation * index * (1.0 - smooth(t * 1.75)))
                    + 0.16 * modulation * (1.0 - smooth(t * 1.5))
            }
            // Align the triangle's crest with the high part of the pulse.
            Pipe => 0.74 * triangle((p + 0.25).fract(), d) + 0.24 * pulse(p, d, 0.32),
            Flute => {
                self.filter += 0.21 * (noise(&mut self.seed) - self.filter);
                0.84 * sine(p) + 0.12 * sine(2.0 * p) + 0.043 * self.filter
            }
            Whale | WhaleReply => sine(p + 0.052 * sine(2.0 * p)) + 0.14 * sine(2.0 * p),
            Reed => {
                let reeds = 0.46 * pulse(p, d, 0.43)
                    + 0.31 * pulse(step(&mut self.second, d * 1.005), d, 0.49)
                    + 0.23 * sine(p);
                self.filter += 0.29 * (reeds - self.filter);
                self.filter
            }
            Waltz => 0.78 * triangle(p, d) + 0.18 * pulse(p, d, 0.42),
            Kick => sine(p),
            Rim | Brush => {
                let white = noise(&mut self.seed);
                self.filter += (white - self.filter) * 0.4;
                if self.part == Rim {
                    0.48 * sine(2.0 * p) + self.filter
                } else {
                    white - self.filter
                }
            }
        };
        let value = tone * self.amplitude * env;
        self.age += 1;
        self.amplitude *= self.decay;
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitch_table_and_band_limited_edges() {
        for key in 36..=96 {
            let ideal = 440.0 * ((f32::from(key) - 69.0) / 12.0).exp2();
            assert!((frequency(key) / ideal - 1.0).abs() < 0.000_001);
        }
        let d = 1.0 / 128.0;
        for width in [0.32, 0.43, 0.49] {
            let mut dc = 0.0;
            for step in 0..128 {
                dc += pulse(step as f32 * d, d, width);
            }
            assert!(dc.abs() < 0.000_1);
            assert!((pulse(width, d, width) - (1.0 - 2.0 * width)).abs() < 0.000_01);
        }
        assert!(triangle(0.5, d) < 1.0);
        assert_eq!(triangle(0.0, d), -triangle(0.5, d));
    }
}
