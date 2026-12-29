//! An island on the cartographers' workbench. The map uses the whole
//! illustration, leaving all copy and controls to the surrounding page.

mod balcony;
mod harbour;
mod island;
mod orbit;
mod projection;
mod village;
mod well;

use crate::{Input, Out, Scene, Side, Sound, world::sea::Sea};
use atoll_tide::{
    Frame, Mood,
    ease::{smooth, span},
    voxel::{Model, Renderer},
};
use orbit::Orbit;
use std::cell::RefCell;

/// Describe the visible part of the village at a slider position.
#[must_use]
pub fn cut_label(percent: i32) -> &'static str {
    // The highest roof ridge is at 26, the eaves at 19 and the boards at 13.
    // A cut hides the layer at its height and everything above it.
    match projection::cut_height(percent as f32 / 100.) {
        27.. => "Roofs on",
        20..=26 => "Through the roofs",
        14..=19 => "Ground floor",
        _ => "Below ground",
    }
}

/// A self-contained, rotatable demonstration of the map viewer.
pub fn new() -> Box<dyn Scene> {
    Box::new(Map {
        model: island::village(),
        renderer: RefCell::default(),
        sea: Sea::default(),
        orbit: Orbit::default(),
        last_at: None,
        click_delay: 0.,
    })
}

struct Map {
    model: Model,
    // Drawing only mutates reusable scratch storage, never the simulation.
    renderer: RefCell<Renderer>,
    sea: Sea,
    orbit: Orbit,
    last_at: Option<f32>,
    click_delay: f32,
}

struct Layout {
    x: i32,
    table: i32,
    compact: bool,
    wide: bool,
    time: f32,
    at: f32,
    colour: f32,
}

fn course(at: f32) -> f32 {
    40. * span(at, 0.07, 0.331)
}

impl Layout {
    fn new(frame: &Frame, input: &Input<'_>, manual: bool) -> Self {
        let (w, h) = (frame.w(), frame.h());
        let wide = w >= 300 && h >= 140;
        let compact = w < 176 || h < 120;
        let at = if input.calm {
            0.5
        } else if manual {
            input.at.max(0.5)
        } else {
            input.at
        };
        Self {
            x: w / 2,
            table: h - if wide {
                32
            } else if compact {
                4
            } else {
                16
            },
            wide,
            compact,
            at,
            time: if input.calm { 0. } else { input.time },
            colour: smooth(span(at, 0.36, 0.49)),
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
            self.click_delay = (self.click_delay - input.dt).max(0.);
            if let Some(old) = self.last_at
                && input.at > old
                && input.at - old < 0.1
                && !self.orbit.manual
            {
                if old < 0.49 && input.at >= 0.49 {
                    out.sound(Sound::Chime);
                } else if old < 0.36 && input.at >= 0.36 {
                    out.sound(Sound::Lamp);
                } else if self.click_delay == 0. && course(old) as i32 != course(input.at) as i32 {
                    // Coalesce arrivals in the same beat during a fast scroll.
                    out.sound(Sound::Block);
                    self.click_delay = 0.075;
                }
            }
        }
        self.last_at = Some(input.at);
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let layout = Layout::new(frame, input, self.orbit.manual);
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
    fn cut_labels_follow_the_roof_and_floor_layers() {
        for (range, label) in [
            (0..=42, "Roofs on"),
            (43..=64, "Through the roofs"),
            (65..=82, "Ground floor"),
            (83..=100, "Below ground"),
        ] {
            for value in range {
                assert_eq!(cut_label(value), label, "{value}");
            }
        }
    }

    #[test]
    fn arrivals_share_clicks_and_light_once_in_forward_order() {
        let mut scene = new();
        let mut out = Out::new();
        for at in [0.20, 0.21, 0.22, 0.23, 0.30, 0.36, 0.42, 0.49, 0.48] {
            scene.step(
                &Input {
                    at,
                    dt: 0.016,
                    ..Input::default()
                },
                &mut out,
            );
        }
        assert_eq!(out.sounds, [Sound::Block, Sound::Lamp, Sound::Chime]);
    }

    #[test]
    fn a_manual_turn_during_construction_shows_the_complete_model() {
        let frame = Frame::new(200, 150);
        let input = Input {
            at: 0.20,
            said: &[("turn", 15)],
            ..Input::default()
        };
        let mut orbit = Orbit::default();
        let before = Layout::new(&frame, &input, orbit.manual);
        assert!(course(before.at) < 40.);
        orbit.step(&input);
        let after = Layout::new(&frame, &input, orbit.manual);
        assert_eq!(after.colour, 1.);
        assert_eq!(course(after.at), 40.);
    }

    #[test]
    fn balcony_covers_every_viewport_and_scroll_extreme() {
        let mut scene = new();
        for (w, h) in [
            (110, 80),
            (130, 110),
            (200, 150),
            (400, 190),
            (170, 230),
            (195, 422),
            (480, 270),
            (640, 460),
        ] {
            let mut frame = Frame::new(w, h);
            scene.resize(w, h, Side::Middle);
            for calm in [false, true] {
                for at in [0., 0.21, 0.5, 0.7, 1.] {
                    let input = Input {
                        at,
                        calm,
                        side: Side::Middle,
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
