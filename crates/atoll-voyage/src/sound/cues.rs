//! Short, independent gestures for actions and wildlife.

use super::{
    HZ,
    synth::{noise, sine, smooth, step},
};
use crate::Sound::{self, *};

pub(super) struct Cue {
    kind: Sound,
    phase: f32,
    second: f32,
    seed: u32,
    low: f32,
    band: f32,
    pitch: f32,
    age: u32,
    length: u32,
    level: f32,
    pub(super) pan: f32,
}

impl Cue {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn length(&self) -> u32 {
        self.length
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn remaining(&self) -> u32 {
        self.length - self.age
    }

    pub(super) fn just_started(&self, sound: Sound) -> bool {
        self.kind == sound && self.age < super::RATE / 40
    }

    pub(super) fn new(kind: Sound, mut seed: u32, level: f32, pan: f32) -> Self {
        let (hz, seconds) = match kind {
            Splash => (420.0, 0.58),
            Plop => (146.8, 0.18),
            Bubble => (370.0, 0.29),
            Step => (112.0, 0.12),
            Jump => (293.7, 0.245),
            Bell => (587.3, 0.74),
            Chime => (440.0, 0.68),
            Pop => (246.9, 0.105),
            Whoosh => (130.0, 0.36),
            Bird => (890.0, 0.67),
            Click => (740.0, 0.049),
            Lamp => (440.0, 0.42),
            Cheer => (290.0, 0.71),
            Sparkle => (880.0, 0.56),
            Wind => (170.0, 0.73),
            Block => (196.0, 0.18),
        };
        // Keep pitched responses in D's pentatonic colours.
        let shift = match kind {
            Bell | Chime | Lamp | Sparkle => [1.0, 1.12246, 1.49831, 0.74915][seed as usize % 4],
            _ => 1.0 + 0.095 * noise(&mut seed),
        };
        Self {
            kind,
            phase: 0.0,
            second: 0.0,
            seed,
            low: 0.0,
            band: 0.0,
            pitch: hz * shift / HZ,
            age: 0,
            length: (seconds * HZ * (1.0 + 0.042 * noise(&mut seed))) as u32,
            level,
            pan,
        }
    }

    pub(super) fn done(&self) -> bool {
        self.age >= self.length
    }

    pub(super) fn sample(&mut self) -> f32 {
        let t = self.age as f32 / self.length as f32;
        let left = 1.0 - t;
        let white = noise(&mut self.seed);
        self.low += 0.053 * (white - self.low);
        self.band += 0.41 * (white - self.band);
        let spray = self.band - self.low;
        let rise = smooth(t * 3.5);
        let bend = match self.kind {
            Plop | Bubble => 0.61 + 1.48 * rise,
            Jump => 0.94 + 0.58 * smooth(t * 1.42),
            Pop | Step | Block => 1.0 + 1.3 * (1.0 - rise),
            Bird => 0.78 + 0.47 * rise - 0.39 * t + 0.045 * sine(6.0 * t),
            Cheer => 0.7 + 0.61 * rise - 0.32 * t + 0.027 * sine(4.0 * t),
            Sparkle => [1.0, 1.33484, 1.4983, 2.0][(t * 4.0) as usize],
            _ => 1.0,
        };
        let p = step(&mut self.phase, bend * self.pitch);
        let overtone = if self.kind == Bell { 2.72 } else { 1.4983 };
        let q = step(&mut self.second, self.pitch * overtone);
        let hit = left * left;
        let body = match self.kind {
            Splash => (2.1 * spray + 2.7 * self.low) * smooth(t * 12.0) * hit,
            Plop | Bubble => (sine(p) + 0.18 * sine(p * 2.0)) * hit,
            Step => (0.7 * sine(p) + 2.2 * self.low + 0.58 * spray) * hit * left,
            Jump => (0.78 * sine(p) + 0.16 * sine(2.0 * p)) * left,
            Bell => sine(p + 0.12 * hit * sine(q)) * hit,
            Chime => 0.72 * sine(p) * hit + 0.57 * sine(q) * smooth((t - 0.16) * 21.0) * left,
            Lamp => {
                // A little switch, then a soft octave as the light blooms.
                let contact = (1.0 - smooth(t * 15.0)) * (0.51 * sine(q) + spray);
                contact + (0.53 * sine(p) + 0.25 * sine(p * 2.0)) * smooth(t * 6.5) * hit
            }
            Pop => sine(p) * hit,
            Whoosh => (4.0 * self.low + 1.1 * spray) * smooth(t * 2.7) * left,
            Bird => {
                let wings = 1.0 - smooth((t - 0.46) * 10.0) + 0.63 * smooth((t - 0.66) * 13.0);
                (sine(p) + 0.24 * sine(p * 2.0) + 0.28 * spray) * wings * smooth(t * 7.0) * left
            }
            Click => (sine(p) + 0.47 * spray) * hit * hit,
            Cheer => {
                (sine(p) + 0.48 * sine(2.0 * p) + 0.53 * sine(q) + 1.9 * spray)
                    * smooth(t * 4.5)
                    * left
            }
            Sparkle => sine(p) * sine(t * 2.0).powi(2) * (1.0 - 0.62 * t),
            Wind => (4.1 * self.low + 0.45 * spray) * sine(t * 0.5),
            Block => (sine(p) + 0.65 * sine(q) + spray) * hit * hit,
        };
        self.age += 1;
        self.level * body * smooth(t * 50.0) * smooth((self.length - self.age) as f32 / 220.0)
    }
}
