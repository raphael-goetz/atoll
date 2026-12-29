//! The lantern gallery. The visitor reads a proposal before Tern flies.
mod actor;
mod harbor;
mod lantern;

use crate::{Input, Out, Scene, Side, Sound, world::sea::Sea};
use atoll_tide::{
    Frame, Mood,
    ease::{lerp, smooth, span, wave},
};

const APPROVAL_SECONDS: f32 = 4.7;

/// Create a fresh lighthouse scene.
pub fn new() -> Box<dyn Scene> {
    Box::<Gallery>::default()
}

#[derive(Default)]
struct Gallery {
    size: (i32, i32),
    sea: Sea,
    waterline: i32,
    // A real page event holds the current line until the next one.
    line: Option<(i32, f32)>,
    reaction: Option<(u8, f32)>,
    previous: Option<f32>,
}

#[derive(Clone, Copy)]
struct View {
    time: f32,
    story: f32,
    pan: f32,
    width: i32,
    home: i32,
    perch: (i32, i32),
    horizon: i32,
    ring: harbor::Ring,
}

impl View {
    fn beam_strength(&self) -> f32 {
        (1. - self.pan) * (0.72 + 0.28 * wave(self.time - 0.7, 12.7))
    }

    fn return_offset(&self) -> i32 {
        (self.width - self.home - 66).clamp(0, 17)
    }
}
fn ramp(p: f32, from: f32, to: f32) -> f32 {
    smooth(span(p, from, to))
}

fn mix(x: i32, y: i32, t: f32) -> i32 {
    lerp(x as f32, y as f32, t).round() as i32
}

impl Gallery {
    fn story(&self, input: &Input<'_>) -> f32 {
        if input.calm {
            return 0.44;
        }
        let Some((line, start)) = self.line else {
            return match input.at {
                p if p < 0.34 => p,
                p if p < 0.55 => 0.34 + 0.12 * span(p, 0.34, 0.55),
                p => 0.46 + 0.14 * span(p, 0.55, 0.70),
            };
        };
        let age = (input.time - start).max(0.);
        match line {
            0 => 0.,
            1 => 0.1 + 0.10 * span(age, 0., 1.4),
            2 => 0.22 + 0.10 * span(age, 0., 1.8),
            3 => 0.34 + 0.10 * span(age, 0., 1.75),
            4 => 0.46 + 0.14 * span(age, 0., APPROVAL_SECONDS),
            _ => 0.6,
        }
    }

    fn view(&self, input: &Input<'_>, w: i32, h: i32) -> View {
        let at = if input.calm { 0. } else { input.at };
        let time = if input.calm { 4. } else { input.time };
        let story = self.story(input);
        // Move the foreground rail out of the way while the bird circles.
        // On wide cards the other settlements are already in view.
        let survey = if self.line.is_some_and(|(n, _)| n < 5) {
            0.
        } else {
            ramp(at, 0.70, 0.81)
        };
        let follow = ramp(story, 0.496, 0.521) - ramp(story, 0.556, 0.577);
        let pan = survey.max(if w < 320 { follow } else { follow * 0.37 });
        let x = if w >= 280 {
            w * 57 / 100
        } else {
            (w / 2).max(61)
        };
        let y = (h * 67 / 100).max(65);
        let perch = (mix(x, w + 64, pan), y);
        let close_horizon = (y + 3).min(h - if w >= 320 { 43 } else { 24 });
        let horizon = mix(close_horizon, h * 32 / 100, pan);
        let ring = harbor::Ring::layout(w, h, pan);
        View {
            time,
            story,
            pan,
            width: w,
            home: x,
            perch,
            horizon,
            ring,
        }
    }
}

impl Scene for Gallery {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        if self.size != (w, h) {
            self.sea = Sea::default();
            self.size = (w, h);
        }
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        if input.calm {
            return;
        }
        for &(name, line) in input.said {
            let repeat = self.line.is_some_and(|(previous, start)| {
                line == previous && (line != 4 || input.time - start < APPROVAL_SECONDS)
            });
            if name == "talk" && (0..=5).contains(&line) && !repeat {
                self.line = Some((line, input.time));
            }
        }
        let view = self.view(input, self.size.0, self.size.1);
        // Ripples are in screen space. A pan must never strand one in the sky.
        if self.waterline != view.horizon {
            self.sea = Sea::default();
            self.waterline = view.horizon;
        }
        self.sea.step(input.dt);
        let (x, y) = view.perch;
        if input.tap
            && let Some((px, py)) = input.pointer
            && (x - 35..=x + 54).contains(&px)
            && (y - 61..=y + 3).contains(&py)
            && !actor::airborne(view.story)
        {
            let which = self.reaction.map_or(0, |(n, _)| (n + 1) % 4);
            self.reaction = Some((which, input.time));
            out.sound(Sound::Bird);
        } else if input.tap
            && let Some((px, py)) = input.pointer
            && py > view.horizon
        {
            self.sea.touch(px, py.max(view.horizon + 6), 0.65);
        }
        if let Some(last) = self.previous.replace(view.story) {
            for (mark, cue) in [
                (0.38, Sound::Pop),
                (actor::TAKEOFF, Sound::Whoosh),
                (actor::IGNITION, Sound::Chime),
            ] {
                if last < mark && view.story >= mark && view.story - last < 0.05 {
                    out.sound(cue);
                }
            }
        }
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let view = self.view(input, frame.w(), frame.h());
        lantern::sky(frame, &view);
        if input.calm {
            harbor::draw(frame, &view, &Sea::default());
        } else {
            harbor::draw(frame, &view, &self.sea);
        }
        if view.pan < 1. {
            lantern::gallery(frame, &view);
        }
        if view.pan < 1. || actor::airborne(view.story) {
            actor::draw(frame, &view, self.reaction.filter(|_| !input.calm));
        }
    }

    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood {
            shade: [0.85, 0.83, 0.99],
            lamp: [1.28, 1.18, 1.03],
            ..Mood::PLAIN
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cut_covers_the_canvas() {
        let mut scene = new();
        let mut out = Out::new();
        for (w, h) in [
            (110, 80),
            (480, 80),
            (130, 110),
            (200, 150),
            (400, 190),
            (170, 230),
            (195, 422),
            (480, 270),
            (640, 460),
        ] {
            let side = Side::Middle;
            scene.resize(w, h, side);
            let mut frame = Frame::new(w, h);
            for calm in [false, true] {
                for at in [
                    0., 0.22, 0.36, 0.42, 0.5, 0.545, 0.58, 0.61, 0.64, 0.67, 0.7, 0.75, 0.92, 1.,
                ] {
                    frame.clear(0);
                    let input = Input {
                        side,
                        at,
                        calm,
                        time: 3.,
                        ..Input::default()
                    };
                    scene.step(&input, &mut out);
                    scene.draw(&mut frame, &input);
                    assert!(
                        (0..h).all(|y| !frame.row(y).contains(&0)),
                        "{w}x{h} at {at}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_plan_waits_for_the_visitor() {
        let mut scene = Gallery::default();
        scene.resize(480, 270, Side::Left);
        let mut out = Out::new();
        let mut input = Input {
            at: 0.54,
            said: &[("talk", 3)],
            ..Input::default()
        };
        scene.step(&input, &mut out);
        input.time = 100.;
        assert!(scene.story(&input) < 0.46);
        input.said = &[("talk", 4)];
        scene.step(&input, &mut out);
        input.time += 2.;
        scene.step(&input, &mut out);
        assert!(actor::airborne(scene.story(&input)));
        input.time += 3.;
        assert!(scene.story(&input) > actor::IGNITION);
        assert!(!actor::airborne(scene.story(&input)));
    }

    #[test]
    fn approval_runs_once_and_can_be_replayed_after_landing() {
        let mut scene = Gallery::default();
        scene.resize(200, 150, Side::Middle);
        let mut out = Out::new();
        let mut input = Input {
            at: 0.5,
            dt: 0.05,
            said: &[("talk", 4)],
            ..Input::default()
        };
        for i in 0..=100 {
            input.time = i as f32 * input.dt;
            scene.step(&input, &mut out);
            input.said = &[];
        }
        assert_eq!(out.sounds, [Sound::Whoosh, Sound::Chime]);
        input.said = &[("talk", 4)];
        scene.step(&input, &mut out);
        assert!(scene.story(&input) < actor::TAKEOFF);
    }

    #[test]
    fn calm_freezes_the_plan_even_after_tapping_the_water() {
        let mut scene = Gallery::default();
        scene.resize(130, 110, Side::Middle);
        let mut out = Out::new();
        let mut input = Input {
            at: 0.5,
            pointer: Some((12, 96)),
            tap: true,
            ..Input::default()
        };
        scene.step(&input, &mut out);
        input.tap = false;
        input.dt = 0.05;
        for _ in 0..5 {
            scene.step(&input, &mut out);
        }
        input.calm = true;
        input.time = 12.;
        input.at = 0.92;
        let mut quiet = Frame::new(130, 110);
        let mut fresh = Frame::new(130, 110);
        scene.draw(&mut quiet, &input);
        Gallery::default().draw(
            &mut fresh,
            &Input {
                calm: true,
                ..Input::default()
            },
        );
        for y in 0..110 {
            assert_eq!(fresh.row(y), quiet.row(y));
        }
    }

    #[test]
    fn taps_cycle_through_four_gestures_without_approving() {
        let mut scene = Gallery::default();
        scene.resize(200, 150, Side::Middle);
        let mut out = Out::new();
        for kind in [0, 1, 2, 3, 0] {
            let input = Input {
                at: 0.5,
                tap: true,
                pointer: Some((94, 64)),
                ..Input::default()
            };
            scene.step(&input, &mut out);
            assert_eq!(scene.reaction, Some((kind, 0.)));
            assert!(scene.story(&input) < 0.46);
        }
        assert_eq!(out.sounds, [Sound::Bird; 5]);
    }
}
