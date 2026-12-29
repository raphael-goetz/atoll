//! A short stereo chorus, four cross-fed echoes and the output stage.

use super::synth::sine;

#[derive(Default)]
pub(super) struct Channel {
    low: f32,
    dc: f32,
}

impl Channel {
    pub(super) fn output(&mut self, input: f32, submerged: f32) -> f32 {
        // Closing the filter before the limiter also darkens the room tail.
        self.low += (0.61 - 0.544 * submerged) * (input - self.low);
        let sample = self.low - self.dc;
        self.dc += sample * 0.0026;
        limit(sample)
    }
}

pub(super) fn limit(x: f32) -> f32 {
    0.9 * x / (0.81 + x * x).sqrt()
}

struct Delay {
    line: Vec<f32>,
    head: usize,
    damped: f32,
}

impl Delay {
    fn new(length: usize) -> Self {
        Self {
            line: vec![0.0; length],
            head: 0,
            damped: 0.0,
        }
    }

    fn put(&mut self, sample: f32) {
        self.line[self.head] = sample;
        self.head += 1;
        if self.head == self.line.len() {
            self.head = 0;
        }
        self.damped += 0.32 * (self.line[self.head] - self.damped);
    }

    fn tap(&self, distance: f32) -> f32 {
        let back = distance as usize;
        let size = self.line.len();
        let a = (self.head + size - back) % size;
        let b = if a == 0 { size - 1 } else { a - 1 };
        self.line[a] + (self.line[b] - self.line[a]) * (distance - back as f32)
    }
}

pub(super) struct Space {
    chorus: Delay,
    room: [Delay; 4],
    left: Channel,
    right: Channel,
}

impl Space {
    pub(super) fn new() -> Self {
        Self {
            chorus: Delay::new(1300),
            room: [1481, 1907, 2311, 2909].map(Delay::new),
            left: Channel::default(),
            right: Channel::default(),
        }
    }

    pub(super) fn process(
        &mut self,
        [l, r]: [f32; 2],
        dry: [f32; 2],
        time: f32,
        deep: f32,
    ) -> [f32; 2] {
        let mono = (l + r) * 0.5;
        let left = self.chorus.tap(731.0 + 92.0 * sine(0.27 * time));
        let right = self.chorus.tap(971.0 + 111.0 * sine(0.31 * time + 0.25));
        self.chorus.put(mono);
        let [a, b, c, d] = self.room.each_ref().map(|delay| delay.damped);
        // Orthogonal feedback matrix, scaled by 0.72 for a tail of about 1 s.
        self.room[0].put(l + 0.36 * (a + b + c + d));
        self.room[1].put(r + 0.36 * (a - b + c - d));
        self.room[2].put(left + 0.36 * (a + b - c - d));
        self.room[3].put(right + 0.36 * (a - b - c + d));
        [
            self.left
                .output(l + left * 0.21 + (a - c) * 0.14 + dry[0], deep),
            self.right
                .output(r + right * 0.21 + (b + d) * 0.14 + dry[1], deep),
        ]
    }
}
