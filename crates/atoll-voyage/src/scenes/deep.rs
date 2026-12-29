//! A shoal of two hundred swimmers connected to a single light on the reef.

mod course;
mod light;
mod reef;
mod school;
mod swimmers;

use crate::{Input, Out, Scene, Side, Sound};
use atoll_tide::{
    Frame, Mood,
    ease::{lerp, smooth, span},
};
use light::Pulse;
use school::{Point, School};

/// Start the dive.
pub fn new() -> Box<dyn Scene> {
    Box::new(Deep {
        size: (480, 270),
        school: School::default(),
        pulse: Pulse::default(),
    })
}

struct Deep {
    size: (i32, i32),
    school: School,
    pulse: Pulse,
}

impl Scene for Deep {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.size = (w, h);
        self.school.reset();
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        let view = View::new(self.size, input);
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
        let view = View::new(self.size, input);
        reef::background(frame, &view);
        reef::machines(frame, &view, self.pulse.age);
        light::connect(frame, &view, &self.school, &self.pulse);
        reef::turtle(frame, &view);
        swimmers::draw(frame, &view, &self.school, &self.pulse);
        reef::foreground(frame, &view);
    }

    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood {
            shade: [0.94, 0.98, 1.0],
            lamp: [1.36, 1.38, 1.27],
            ..Mood::PLAIN
        }
    }
}

/// Positions in screen pixels. Camera travel is slower in the far layers.
struct View {
    w: f32,
    h: f32,
    tall: bool,
    t: f32,
    at: f32,
    surface: f32,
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
            (0.24, 2.4)
        } else {
            (input.at, input.time)
        };
        let w = width as f32;
        let h = height as f32;
        let tall = input.side == Side::Top || width <= height;
        let surface = 1.0 - smooth(span(at, 0.0, 0.1)) + smooth(span(at, 0.9, 1.0));
        let compare = smooth(span(at, 0.60, 0.66)) * smooth(span(at, 0.85, 0.80));
        let descent = h * 0.44 * surface;
        let bed = h - 27.0 + descent - compare * 14.0;
        let cx = w * if tall { 0.5 } else { 0.68 };
        let sw = (if tall { w * 0.91 } else { w * 0.56 }).min(360.0);
        let top = h * if tall { 0.41 } else { 0.13 };
        let bottom = h - 67.0;
        let sh = (bottom - top).max(64.0);
        let center = Point::new(cx, (top + bottom) * 0.5 + descent - compare * 10.0);
        let gap = (sw * 0.53).clamp(72.0, 166.0);
        let pearl = Point::new(cx - compare * gap * 0.5, bed);
        let furnace = Point::new(lerp(w + 36.0, cx + gap * 0.5, compare), bed);
        Self {
            w,
            h,
            tall,
            t,
            at,
            surface,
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
    fn full_dive_at_each_canvas_size() {
        let mut scene = new();
        for (w, h) in [(170, 230), (195, 422), (480, 270), (640, 460)] {
            let side = if w < h { Side::Top } else { Side::Left };
            scene.resize(w, h, side);
            let mut frame = Frame::new(w, h);
            for calm in [false, true] {
                for at in [0.0, 0.10, 0.24, 0.5, 0.57, 0.63, 0.74, 0.88, 1.0] {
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
    fn the_whole_number_fits_on_a_phone() {
        assert_eq!(COUNT, 200);
        for size in [(170, 230), (195, 422)] {
            let input = Input {
                side: Side::Top,
                at: 0.24,
                ..Input::default()
            };
            let view = View::new(size, &input);
            for id in 0..COUNT {
                let (x, y) = course::goal(&view, id).p.pixel();
                assert!((6..size.0 - 6).contains(&x));
                assert!((size.1 * 2 / 5..size.1 - 50).contains(&y));
            }
        }
    }
}
