//! On the cartographers' balcony a model assembles, lights up and opens.

mod balcony;
mod harbour;
mod island;
mod orbit;
mod projection;
mod well;

use std::cell::RefCell;

use atoll_tide::{
    Frame, Mood,
    ease::{smooth, span},
    voxel::{Model, Renderer},
};

use crate::{Input, Out, Scene, Side, Sound, world::sea::Sea};
use orbit::Orbit;

/// A self-contained, rotatable demonstration of the map viewer.
pub fn new() -> Box<dyn Scene> {
    Box::new(Map {
        model: island::village(),
        renderer: RefCell::default(),
        sea: Sea::default(),
        orbit: Orbit::default(),
        last_at: None,
    })
}

struct Map {
    model: Model,
    // Drawing only mutates reusable scratch storage, never the simulation.
    renderer: RefCell<Renderer>,
    sea: Sea,
    orbit: Orbit,
    last_at: Option<f32>,
}

struct Layout {
    x: i32,
    table: i32,
    compact: bool,
    wide: bool,
    time: f32,
    at: f32,
    colour: f32,
    flight: f32,
}

impl Layout {
    fn new(frame: &Frame, input: &Input<'_>, manual: bool) -> Self {
        let (w, h) = (frame.w(), frame.h());
        let compact = w < 350;
        let wide = w * 4 > h * 5 && matches!(input.side, Side::Left | Side::Right);
        let x = if wide {
            if input.side == Side::Left {
                w * 7 / 10
            } else {
                w * 3 / 10
            }
        } else {
            w / 2
        };
        let at = if input.calm {
            0.55
        } else if manual {
            input.at.max(0.55)
        } else {
            input.at
        };
        let flight = smooth(span(at, 0.85, 1.));
        let drop = ((1. - smooth(span(at, 0., 0.1))) * 16. + flight * flight * 150.) as i32;
        let table = h - if compact { 45 } else { 58 };
        Self {
            x,
            table: table + drop,
            wide,
            compact,
            at,
            flight,
            time: if input.calm { 0. } else { input.time },
            colour: smooth(span(at, 0.4, 0.55)),
        }
    }
}

impl Scene for Map {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.renderer.get_mut().resize(w, h);
        self.orbit.resize(w);
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        self.orbit.step(input);
        if !input.calm {
            self.sea.step(input.dt);
            if let Some(old) = self.last_at {
                for (at, sound) in [
                    (0.12, Sound::Block),
                    (0.25, Sound::Block),
                    (0.41, Sound::Lamp),
                    (0.54, Sound::Chime),
                    (0.86, Sound::Whoosh),
                ] {
                    if old < at && at <= input.at && input.at - old < 0.1 {
                        out.sound(sound);
                    }
                }
            }
        }
        self.last_at = Some(input.at);
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let layout = Layout::new(frame, input, self.orbit.cut.is_some());
        harbour::night(frame, &self.sea, &layout);
        balcony::stage(frame, &layout);
        projection::island(
            frame,
            &layout,
            &self.model,
            &mut self.renderer.borrow_mut(),
            &self.orbit,
        );
        balcony::builders(frame, &layout);
    }

    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood {
            shade: [0.86, 0.85, 0.96],
            lamp: [1.32, 1.2, 1.06],
            ..Mood::PLAIN
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balcony_covers_every_viewport_and_scroll_extreme() {
        let mut scene = new();
        for (w, h) in [(170, 230), (195, 422), (480, 270), (640, 460)] {
            let mut frame = Frame::new(w, h);
            let side = if w == 640 { Side::Left } else { Side::Top };
            scene.resize(w, h, side);
            for calm in [false, true] {
                for at in [0., 0.21, 0.5, 0.7, 1.] {
                    let input = Input {
                        at,
                        calm,
                        side,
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
}
