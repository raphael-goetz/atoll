//! A continuous, sample-clocked score. All sources, including ambience and
//! feedback, are local to the player. There is no audio work until opt-in.

mod cues;
mod score;
mod shore;
mod space;
mod synth;
#[cfg(not(target_arch = "wasm32"))]
mod wav;
#[cfg(not(target_arch = "wasm32"))]
pub use wav::write_wav;

use crate::{SCENES, Sound};
use cues::Cue;
use shore::Shore;
use space::Space;
use synth::{Part, Voice, noise, smooth};

/// Rate of the generated PCM. Web Audio resamples to the output device.
pub const RATE: u32 = 44_100;
const HZ: f32 = RATE as f32;
const BAR: u32 = RATE * 5 / 2;
const TOTAL: u32 = BAR * 40;

type Mix = [f32; 17];

// One fader per instrument family, then surf, wind, insects, wood, depth
// distant voices and gulls. The order of the rows is the page's SCENES order.
#[rustfmt::skip]
const MIX: [Mix; SCENES.len()] = [
    // pad   pick bass glass pipe box flute whale reed kit    sea wind chirr wood deep crowd gulls
    [1.12, 1.00, 0.0, 0.00, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,  1.2, 0.6, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.94, 0.84, 0.8, 0.78, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,  1.4, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.74, 0.37, 0.8, 0.00, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,  0.5, 0.5, 1.0, 0.0, 0.0, 1.0, 0.0],
    [0.96, 0.48, 0.3, 0.00, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,  0.1, 0.1, 0.2, 1.0, 0.0, 0.0, 0.0],
    [1.06, 0.28, 0.0, 1.27, 0.0, 0.3, 0.0, 0.0, 0.0, 0.0,  0.5, 1.0, 0.5, 0.0, 0.0, 0.0, 0.0],
    [0.95, 0.00, 0.0, 0.00, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,  0.4, 1.1, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.91, 0.30, 0.5, 0.37, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,  0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    [0.79, 0.00, 0.0, 0.00, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,  0.5, 0.8, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.83, 0.68, 0.7, 0.48, 0.2, 0.2, 1.0, 0.0, 0.0, 0.5,  1.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0],
];

fn channel(part: Part) -> usize {
    use Part::*;
    match part {
        Pad => 0,
        Strings => 1,
        Bass => 2,
        Glass => 3,
        Pipe => 4,
        BoxBell => 5,
        Flute => 6,
        Whale | WhaleReply => 7,
        Reed | Waltz => 8,
        Kick | Rim | Brush => 9,
    }
}

struct Faders {
    current: Mix,
    from: Mix,
    scene: usize,
    requested: usize,
    elapsed: u32,
}

impl Faders {
    fn new(scene: usize) -> Self {
        Self {
            current: MIX[scene],
            from: MIX[scene],
            requested: scene,
            scene,
            elapsed: BAR * 2,
        }
    }

    fn beat(&mut self) {
        if self.scene != self.requested {
            self.from = self.current;
            self.scene = self.requested;
            self.elapsed = 0;
        }
    }

    fn advance(&mut self) {
        if self.elapsed < BAR * 2 {
            self.elapsed += 1;
            let position = smooth(self.elapsed as f32 / (BAR * 2) as f32);
            for (i, gain) in self.current.iter_mut().enumerate() {
                *gain = self.from[i] + (MIX[self.scene][i] - self.from[i]) * position;
            }
        }
    }
}

/// A stereo instrument with bounded polyphony. All transport timing is in
/// samples, independent of animation cadence, browser time and buffer sizes.
pub struct Player {
    frame: u32,
    tick: u8,
    next_tick: u32,
    faders: Faders,
    voices: Vec<Voice>,
    cues: Vec<Cue>,
    seed: u32,
    shore: Shore,
    space: Space,
    last: [f32; 2],
}

impl Player {
    /// Start at the top of the score in the requested scene.
    pub fn new(name: &str) -> Self {
        let scene = SCENES.iter().position(|&id| id == name).unwrap_or_default();
        Self {
            frame: 0,
            tick: 0,
            next_tick: 0,
            faders: Faders::new(scene),
            voices: Vec::with_capacity(32),
            cues: Vec::with_capacity(8),
            seed: 551_391,
            shore: Shore::default(),
            space: Space::new(),
            last: [0.0; 2],
        }
    }

    /// Take the latest scroll position on the next beat, even mid-fade.
    pub fn scene(&mut self, name: &str) {
        if let Some(scene) = SCENES.iter().position(|&id| id == name) {
            self.faders.requested = scene;
        }
    }

    /// Play a quiet variant of a scene effect. Bound the work on input bursts.
    pub fn play(&mut self, sound: Sound) {
        if self.cues.len() >= 8 || self.cues.iter().any(|cue| cue.just_started(sound)) {
            return;
        }
        let previous = self.seed;
        let pan = noise(&mut self.seed) * 0.38;
        // The two low bits choose the pitched variant. Two successive
        // strikes should never play exactly the same interval.
        if self.seed % 4 == previous % 4 {
            self.seed ^= 2;
        }
        // A strike just before a change will ring mostly over the new chord.
        let bar = ((self.frame + RATE / 5) % TOTAL / BAR) as usize;
        self.cues.push(Cue::action(sound, self.seed, pan, bar));
    }

    fn distant(&mut self, sound: Sound, level: f32, pan: f32) {
        if level > 0.0 && self.cues.len() < 8 {
            // Wildlife belongs to the score. A click mustn't alter the next
            // call, or the sound still ringing at the splice of a preview.
            self.cues
                .push(Cue::distant(sound, 19_341 + self.frame, level, pan));
        }
    }

    fn conduct(&mut self) {
        let bar = (self.frame / BAR) as usize;
        let tick = self.tick;
        if tick == 0 {
            self.shore.begin_bar(bar as u32);
        }
        if tick.is_multiple_of(12) {
            self.faders.beat();
        }
        score::play(bar, tick, |part, pitch, length, weight, pan| {
            let i = channel(part);
            // Let the last call trail off when surfacing instead of
            // starting another long slide under the first waltz measure.
            if MIX[self.faders.scene][i] > 0.0
                || (self.faders.current[i] > 0.0 && !matches!(part, Part::Whale | Part::WhaleReply))
            {
                self.voices
                    .push(Voice::new(part, pitch, length, weight, pan, self.frame));
            }
        });

        let [.., depth, crowd, gulls] = self.faders.current;
        // The accents recur every four bars, but the shore takes seven
        // bars to go through its offsets. Calls stay off the drum grid.
        let call = tick.saturating_sub((bar * 5 % 7) as u8);
        match (bar % 4, call) {
            (1, 17) | (3, 32) => self.distant(Sound::Cheer, 0.022 * crowd, -0.5),
            (1, 20) | (3, 34) => self.distant(Sound::Cheer, 0.017 * crowd, 0.63),
            (0, 35) | (2, 7) | (2, 13) | (3, 41) => {
                let pan = if call == 13 || call == 35 { -0.5 } else { 0.45 };
                self.distant(Sound::Bubble, 0.046 * depth, pan);
            }
            (1, 6) | (1, 26) | (3, 11) => self.distant(
                Sound::Bird,
                0.022 * gulls,
                if call == 26 { 0.3 } else { -0.6 },
            ),
            _ => {}
        }
        self.tick = (tick + 1) % 48;
        self.next_tick = (self.frame / BAR) * BAR + (u32::from(tick) + 1) * BAR / 48;
    }

    fn sample(&mut self) -> [f32; 2] {
        if self.frame == self.next_tick {
            self.conduct();
        }
        let mix = &self.faders.current;
        let time = self.frame as f32 / HZ;
        let mut stereo = self
            .shore
            .sample(time, [mix[10], mix[11], mix[12], mix[13], mix[14]]);
        let add = |out: &mut [f32; 2], value: f32, pan: f32| {
            out[0] += value * (1.0 - pan * 0.64);
            out[1] += value * (1.0 + pan * 0.64);
        };
        self.voices.retain_mut(|voice| {
            add(
                &mut stereo,
                voice.sample() * mix[channel(voice.part)],
                voice.pan,
            );
            !voice.done()
        });
        // Only the scenery should echo. A rapid line of painted pixels
        // mustn't leave a trail in the delay network.
        let mut actions = [0.0; 2];
        self.cues.retain_mut(|cue| {
            let out = if cue.distant {
                &mut stereo
            } else {
                &mut actions
            };
            add(out, cue.sample(), cue.pan);
            !cue.done()
        });
        let value = self.space.process(stereo, actions, time, mix[14]);
        self.faders.advance();
        // Keep all ringing notes and delays alive. Hold one sample at the
        // downbeat so a finite capture also joins at exactly equal values.
        if self.frame != 0 {
            self.last = value;
        }
        self.frame += 1;
        if self.frame == TOTAL {
            self.frame = 0;
            self.next_tick = 0;
        }
        self.last
    }

    /// Fill the common length of two planar PCM buffers at [RATE].
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            [*l, *r] = self.sample();
        }
    }
}

#[cfg(test)]
mod tests;
