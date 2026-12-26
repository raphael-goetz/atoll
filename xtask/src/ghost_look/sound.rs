//! Original mono effects. All times are in seconds, frequencies in Hz.
#[cfg(feature = "ghost-sounds")]
mod encode;
mod metal;
mod voices;

use std::f64::consts::{PI, TAU};

pub(super) const RATE: u32 = 44_100;
const HZ: f64 = RATE as f64;
const PEAK: f64 = 0.707_945_784; // -3 dBFS

pub(super) struct Cue {
    pub(super) key: &'static str,
    pub(super) subtitle: &'static str,
    pub(super) level: f64,
    ms: u32,
    synth: fn(&mut [f64]),
}

const fn cue(
    key: &'static str,
    subtitle: &'static str,
    level: f64,
    ms: u32,
    synth: fn(&mut [f64]),
) -> Cue {
    Cue {
        key,
        subtitle,
        level,
        ms,
        synth,
    }
}

pub(super) const CUES: &[Cue] = &[
    cue(
        "heart_far",
        "A heart beats in the distance",
        0.30,
        670,
        |s| voices::heart(s, false),
    ),
    cue("heart_near", "A heart pounds close by", 0.72, 380, |s| {
        voices::heart(s, true)
    }),
    cue(
        "breath",
        "Somebody breathes behind you",
        0.46,
        2480,
        voices::breath,
    ),
    cue(
        "whisper",
        "Somebody whispers at your shoulder",
        0.41,
        2160,
        voices::whisper,
    ),
    cue(
        "hunt",
        "A low drone fills the house",
        0.16,
        12000,
        voices::hunt,
    ),
    cue(
        "music_box",
        "A music box plays in the distance",
        0.37,
        7750,
        metal::box_song,
    ),
    cue("shriek", "The ghost shrieks", 0.56, 2640, voices::shriek),
    cue("creak", "A door creaks open", 0.53, 2230, metal::hinge),
    cue("clock", "The hall clock strikes", 0.69, 5420, metal::clock),
    cue("key", "You pick up a key", 0.54, 760, metal::key),
    cue("lock", "A lock clicks open", 0.62, 1210, metal::lock),
];

fn sine(cycles: f64) -> f64 {
    (TAU * cycles).sin()
}

fn ramp(x: f64) -> f64 {
    let v = x.clamp(0., 1.);
    v * v * (3. - 2. * v)
}

fn window(t: f64, start: f64, end: f64) -> f64 {
    (PI * ((t - start) / (end - start)).clamp(0., 1.))
        .sin()
        .powi(2)
}

// A repeatable source of air and grit. Each instrument has its own seed.
fn noise(mut state: u32) -> impl FnMut() -> f64 {
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state as f64 / u32::MAX as f64) * 2. - 1.
    }
}

// Second-order bandpass with a movable centre and a fixed bandwidth.
#[derive(Default, Clone, Copy)]
struct Resonator {
    prev: f64,
    older: f64,
}

impl Resonator {
    fn ring(&mut self, input: f64, frequency: f64, width: f64) -> f64 {
        let r = (-PI * width / HZ).exp();
        let phase = TAU * frequency / HZ;
        let y = 2. * r * phase.cos() * self.prev - r * r * self.older
            + (1. - r * r).sqrt() * phase.sin() * input;
        self.older = self.prev;
        self.prev = y;
        y
    }
}

// Unequal returns from four walls, with high frequencies absorbed each trip.
fn room(samples: &mut [f64], wet: f64) {
    for delay in [1291, 2029, 3253, 4339] {
        let mut reflected = 0.;
        for i in delay..samples.len() {
            reflected += 0.29 * (samples[i - delay] - reflected);
            samples[i] += wet * reflected;
        }
    }
}

impl Cue {
    pub(super) fn len(&self) -> usize {
        (self.ms * RATE / 1000) as usize
    }

    pub(super) fn samples(&self) -> Vec<f32> {
        let mut signal = vec![0.; self.len()];
        (self.synth)(&mut signal);
        if self.key != "hunt" {
            let last = signal.len() - 1;
            for (i, s) in signal.iter_mut().enumerate() {
                *s *= ramp(i as f64 / (HZ * 0.004)) * ramp((last - i) as f64 / (HZ * 0.052));
            }
        }
        let max = signal.iter().fold(0.0_f64, |v, s| v.max(s.abs()));
        signal
            .into_iter()
            .map(|s| (s * (PEAK / max)) as f32)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_shots_fade_and_the_hunt_is_continuous_across_the_join() {
        for cue in CUES {
            let pcm = cue.samples();
            let last = pcm.len() - 1;
            let peak = pcm.iter().fold(0.0_f32, |p, x| p.max(x.abs()));
            assert!((peak - PEAK as f32).abs() < 0.00001, "{}", cue.key);
            assert!(pcm.iter().all(|x| x.is_finite()));
            if cue.key == "hunt" {
                assert_eq!(cue.len(), RATE as usize * 12);
                let join = pcm[0] - pcm[last];
                assert!((join - (pcm[1] - pcm[0])).abs() < 0.0001);
                assert!((join - (pcm[last] - pcm[last - 1])).abs() < 0.0001);
                for portion in pcm.chunks_exact(RATE as usize / 10) {
                    assert!(portion.iter().any(|x| x.abs() > 0.03));
                }
            } else {
                assert_eq!([pcm[0], pcm[last]], [0.; 2]);
            }
        }
    }

    #[cfg(feature = "ghost-sounds")]
    #[test]
    fn shipped_clips_decode_at_the_right_length_and_level() -> anyhow::Result<()> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(super::super::LOOK);
        for cue in CUES {
            let bytes = std::fs::read(path.join(format!("sounds/{}.ogg", cue.key)))?;
            let peak = cue.measure(&bytes)?;
            assert!(
                (peak - PEAK as f32).abs() < 0.026,
                "{} peaks at {peak}",
                cue.key
            );
        }
        Ok(())
    }
}
