//! A shoal of two hundred swimmers connected to a single light on the reef.

mod course;
mod light;
mod machines;
mod reef;
mod school;
mod swimmers;

use crate::{Input, Out, Scene, Side, Sound};
use atoll_tide::{
    Frame, Mood,
    ease::{smooth, span},
};
use light::Pulse;
use school::{Point, School};

/// Start the dive.
pub fn new() -> Box<dyn Scene> {
    Box::new(Deep {
        size: (480, 270),
        school: School::default(),
        pulse: Pulse::default(),
        progress: Progress::default(),
    })
}

struct Deep {
    size: (i32, i32),
    school: School,
    pulse: Pulse,
    progress: Progress,
}

// A short flick can pass the whole number in two frames. Hold just the
// picture, never the page scroll. A direct seek starts at its requested view.
#[derive(Default)]
struct Progress {
    shown: Option<f32>,
    remaining: f32,
}

impl Progress {
    fn advance(&mut self, input: &Input<'_>) {
        let at = input.at;
        if input.calm || at < 0.18 {
            self.remaining = 0.0;
        } else if self.shown.is_some_and(|last| last < 0.18) || (self.shown.is_none() && at <= 0.50)
        {
            self.remaining = 0.48;
        } else {
            self.remaining = (self.remaining - input.dt).max(0.0);
        }
        let visible = if self.remaining > 0.0 {
            at.min(0.50)
        } else if let Some(last) = self.shown.filter(|_| !input.calm && input.dt > 0.0) {
            // Let the school swim out of a held pose. A jump straight to
            // the new scroll position would skip both the 1 and the split.
            let rate = if last < 0.70 { 0.32 } else { 1.2 };
            at.min(last.max(0.50) + rate * input.dt)
        } else {
            at
        };
        self.shown = Some(visible);
    }

    fn view(&self, size: (i32, i32), input: &Input<'_>) -> View {
        View::new(
            size,
            &Input {
                at: self.shown.unwrap_or(input.at),
                ..*input
            },
        )
    }
}

impl Scene for Deep {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.size = (w, h);
        self.school.reset();
        self.progress = Progress::default();
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        self.progress.advance(input);
        let view = self.progress.view(self.size, input);
        self.school.step(&view, input);
        if input.calm {
            self.pulse.age = 2.0;
        } else if input.tap {
            self.pulse.send(&view, &self.school);
            out.sound(Sound::Bubble);
        } else {
            self.pulse.age = (self.pulse.age + input.dt).min(2.0);
        }
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let view = self.progress.view(self.size, input);
        reef::background(frame, &view);
        machines::draw(frame, &view, self.pulse.age);
        light::connect(frame, &view, &self.school, &self.pulse);
        swimmers::draw(frame, &view, &self.school, &self.pulse);
    }

    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood {
            shade: [0.94, 0.98, 1.0],
            lamp: [1.36, 1.38, 1.27],
            ..Mood::PLAIN
        }
    }
}

/// Positions in screen pixels, with the grid centered under the number.
struct View {
    w: f32,
    h: f32,
    block: i32,
    t: f32,
    at: f32,
    compare: f32,
    center: Point,
    size: Point,
    pearl: Point,
    furnace: Point,
}

impl View {
    fn new((width, height): (i32, i32), input: &Input<'_>) -> Self {
        // The still is also the fallback image when scripting is unavailable.
        let (at, t) = if input.calm {
            (0.5, 2.4)
        } else {
            (input.at, input.time)
        };
        let w = width as f32;
        let h = height as f32;
        // A 16-pixel reef in the large and half frames, 8 in the small
        // frame. The camera and both machines share the same grid origin.
        let block = if width >= 180 && height >= 130 { 16 } else { 8 };
        let b = block as f32;
        let compare = smooth(span(at, 0.64, 0.70)) * smooth(span(at, 0.86, 0.81));
        let bed = h - b + 1.0;
        let cx = (width / 2) as f32;
        let top = (h * 0.115).clamp(8.0, 28.0);
        let bottom = bed - b - (h * 0.09).clamp(7.0, 19.0);
        let sh = (bottom - top).max(38.0);
        let sw = (w * if width >= 300 { 0.83 } else { 0.9 }).min(sh * 3.0);
        let center = Point::new(cx, (top + bottom) * 0.5 - compare * b * 0.37);
        let half_gap = (w * 0.215 / b).floor().max(2.0) * b;
        let pearl = Point::new(cx - compare * half_gap, bed);
        // Both are fixed on the sand grid. As the view shifts right the
        // furnace lifts clear of the sand behind its first bubbles.
        let rise = smooth(span(compare, 0.35, 0.95));
        let furnace = Point::new(
            pearl.x + 2.0 * half_gap + b * 0.5,
            bed + (1.0 - rise) * b * 2.0,
        );
        Self {
            w,
            h,
            block,
            t,
            at,
            compare,
            center,
            size: Point::new(sw, sh),
            pearl,
            furnace,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::school::COUNT;
    use super::*;

    #[test]
    fn fast_scroll_preserves_the_main_pose_but_direct_seeks_are_immediate() {
        let mut progress = Progress::default();
        let mut input = Input {
            dt: 0.05,
            at: 0.1,
            ..Input::default()
        };
        progress.advance(&input);
        input.at = 0.71;
        for _ in 0..9 {
            progress.advance(&input);
            assert_eq!(progress.shown, Some(0.5));
        }
        let mut saw_one = false;
        for _ in 0..18 {
            progress.advance(&input);
            saw_one |= progress.shown.is_some_and(|at| (0.56..0.61).contains(&at));
        }
        assert!(saw_one);
        assert_eq!(progress.shown, Some(input.at));
        let mut seek = Progress::default();
        seek.advance(&input);
        assert_eq!(seek.shown, Some(input.at));
    }

    #[test]
    fn jumping_over_the_entire_scene_still_reveals_both_numbers() {
        let mut progress = Progress::default();
        let mut school = School::default();
        let mut input = Input {
            dt: 1.0 / 60.0,
            ..Input::default()
        };
        progress.advance(&input);
        input.at = 1.0;
        let mut held = 0;
        let mut gathered = false;
        for _ in 0..90 {
            input.time += input.dt;
            progress.advance(&input);
            let view = progress.view((400, 190), &input);
            school.step(&view, &input);
            let mut left = view.w;
            let mut right = 0.0_f32;
            for swimmer in &school.swimmers {
                left = left.min(swimmer.p.x);
                right = right.max(swimmer.p.x);
            }
            if view.at == 0.5 {
                held += 1;
                assert!(right - left > 290.0);
            }
            if (0.59..0.61).contains(&view.at) && right - left < 120.0 {
                gathered = true;
            }
        }
        assert!(held >= 28);
        assert!(gathered);
        assert_eq!(progress.shown, Some(1.0));
    }

    #[test]
    fn full_dive_at_each_canvas_size() {
        let mut scene = new();
        for (w, h) in [
            (110, 80),
            (110, 270),
            (480, 80),
            (179, 129),
            (180, 130),
            (130, 110),
            (200, 150),
            (400, 190),
            (170, 230),
            (195, 422),
            (480, 270),
            (640, 460),
        ] {
            let side = Side::Middle;
            let mut frame = Frame::new(w, h);
            for calm in [false, true] {
                for at in [0.0, 0.10, 0.24, 0.5, 0.57, 0.63, 0.74, 0.88, 1.0] {
                    // Seek each pose independently. Holding on a flick
                    // would otherwise keep testing the same number.
                    scene.resize(w, h, side);
                    let input = Input {
                        side,
                        at,
                        calm,
                        time: 3.1,
                        dt: 0.05,
                        ..Input::default()
                    };
                    scene.step(&input, &mut Out::new());
                    scene.draw(&mut frame, &input);
                    for y in 0..h {
                        assert!(!frame.row(y).contains(&0));
                    }
                }
            }
        }
    }

    #[test]
    fn calm_is_the_same_still_through_a_tap_and_a_seek() {
        let mut scene = new();
        scene.resize(200, 150, Side::Middle);
        let mut before = Frame::new(200, 150);
        let mut after = Frame::new(200, 150);
        let mut out = Out::new();
        let mut input = Input {
            calm: true,
            side: Side::Middle,
            ..Input::default()
        };
        scene.step(&input, &mut out);
        scene.draw(&mut before, &input);
        input.time = 7.6;
        input.at = 0.75;
        input.pointer = Some((45, 92));
        input.tap = true;
        scene.step(&input, &mut out);
        scene.draw(&mut after, &input);
        assert!(out.sounds.is_empty());
        for y in 0..150 {
            assert_eq!(before.row(y), after.row(y));
            for x in 0..200 {
                assert_eq!(before.light_at(x, y), after.light_at(x, y));
            }
        }
    }

    #[test]
    fn the_whole_number_fits_in_every_frame() {
        assert_eq!(COUNT, 200);
        for size in [
            (110, 80),
            (130, 110),
            (200, 150),
            (400, 190),
            (170, 230),
            (195, 422),
        ] {
            let input = Input {
                side: Side::Middle,
                at: 0.50,
                ..Input::default()
            };
            let view = View::new(size, &input);
            for id in 0..COUNT {
                let (x, y) = course::goal(&view, id).p.pixel();
                assert!((3..size.0 - 3).contains(&x));
                assert!((5..size.1 - view.block * 2).contains(&y));
            }
        }
    }
}
