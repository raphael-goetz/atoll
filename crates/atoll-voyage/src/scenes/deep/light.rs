//! Living strands between the machines and the shoal.

use super::{Point, School, View, course::TETHERS, school::COUNT};
use atoll_tide::{
    Frame, GLOW,
    ease::{smooth, span},
    ink::*,
};

pub(super) struct Pulse {
    pub age: f32,
    arrival: [f32; COUNT],
}

impl Default for Pulse {
    fn default() -> Self {
        Self {
            age: 2.0,
            arrival: [0.0; COUNT],
        }
    }
}

impl Pulse {
    pub(super) fn send(&mut self, view: &View, school: &School) {
        self.age = 0.0;
        // Freeze the wavefront on tap. A diver turning or a scroll during
        // flight must not skip the wave or make it flash twice.
        let root = view.pearl + Point::new(0.0, -(view.block as f32));
        let mut farthest = 1.0_f32;
        for (dt, s) in self.arrival.iter_mut().zip(&school.swimmers) {
            *dt = (s.p - root).length();
            farthest = farthest.max(*dt);
        }
        for dt in &mut self.arrival {
            *dt = 0.085 + *dt * (0.78 / farthest);
        }
    }

    pub(super) fn intensity(&self, id: usize) -> f32 {
        let age = self.age - self.arrival[id];
        smooth(span(age, -0.05, 0.0)) * smooth(span(age, 0.24, 0.0))
    }
}

struct Strand {
    start: Point,
    end: Point,
    warm: bool,
    length: f32,
    phase: f32,
    wave: f32,
}

impl Strand {
    fn draw(&self, frame: &mut Frame) {
        let (shadow, body, hot) = if self.warm {
            (PINK_6, ORANGE_3, GOLD_3)
        } else {
            (SKY_4, SKY_9, SKY_10)
        };
        let delta = self.end - self.start;
        let mut prev = self.start;
        // The current bows the middle of the strand, but both ends are
        // locked to moving objects. Keep a little slack even near the lamp.
        let swing = self.phase.sin() * delta.y.abs().min(104.0) * 0.07;
        let bend = delta.x * 0.06;
        let n = ((delta.x.abs() + delta.y.abs()) * 0.32).clamp(12.0, 56.0) as i32;
        for j in 1..=n {
            let q = j as f32 / n as f32;
            if q > self.length {
                break;
            }
            let bow = 4.0 * q * (1.0 - q);
            let x = self.start.x + delta.x * smooth(q) + swing * bow;
            let y = self.start.y + delta.y * q - bend * bow * (1.0 - 2.0 * q);
            let point = Point::new(x, y);
            let ripple = (q - self.phase.fract()).abs() < 0.042;
            let burst = (q - self.wave).abs() < 0.12;
            let (a, b) = prev.pixel();
            let (c, d) = point.pixel();
            if q < 0.24 || burst {
                frame.line(a + 1, b, c + 1, d, if burst { hot } else { shadow });
            }
            let ink = if burst {
                WHITE_3 | GLOW
            } else if ripple || q < 0.08 {
                hot | GLOW
            } else if q < 0.68 || self.warm {
                body | GLOW
            } else {
                SKY_7
            };
            frame.line(a, b, c, d, ink);
            if ripple || burst {
                frame.light(c, d, 75);
                if burst {
                    frame.lamp(c, d, 6, 56);
                }
            }
            prev = point;
        }
    }
}

pub(super) fn connect(frame: &mut Frame, view: &View, school: &School, pulse: &Pulse) {
    for (n, id) in TETHERS.into_iter().enumerate() {
        let transfer = id >= COUNT / 2;
        let warm = transfer && view.compare > 0.5;
        let start = if warm {
            view.furnace
                + Point::new(
                    (n as f32 - 5.5) * view.block as f32 * 0.45,
                    -2.0 * view.block as f32,
                )
        } else {
            view.pearl + Point::new((n as f32 - 3.5) * 0.55, -(view.block as f32))
        };
        let length = if transfer {
            smooth((view.compare * 2.0 - 1.0).abs() * 1.7)
        } else {
            1.0
        };
        Strand {
            start,
            end: school.swimmers[id].p,
            warm,
            length,
            phase: view.t * (0.48 + 0.013 * n as f32) + n as f32 * 0.39,
            wave: pulse.age / pulse.arrival[id].max(0.01),
        }
        .draw(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Input;

    #[test]
    fn one_flash_per_swimmer_even_if_the_school_moves() {
        let mut school = School::default();
        let input = Input {
            at: 0.23,
            ..Input::default()
        };
        let view = View::new((480, 270), &input);
        school.step(&view, &input);
        let mut pulse = Pulse::default();
        pulse.send(&view, &school);
        let mut count = [0; COUNT];
        let mut bright = [false; COUNT];
        for step in 0..30 {
            pulse.age = step as f32 * 0.05;
            for id in 0..COUNT {
                let on = pulse.intensity(id) > 0.5;
                if on && !bright[id] {
                    count[id] += 1;
                }
                bright[id] = on;
            }
        }
        assert_eq!(count, [1; COUNT]);
    }
}
