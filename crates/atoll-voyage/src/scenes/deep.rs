//! deep owns this scene.

use crate::{Input, Out, Scene, Side};
use atoll_tide::{Frame, Mood, ink::*};

/// Create a fresh scene.
pub fn new() -> Box<dyn Scene> {
    Box::new(Backdrop)
}

struct Backdrop;

impl Scene for Backdrop {
    fn resize(&mut self, _w: i32, _h: i32, _side: Side) {}
    fn step(&mut self, _input: &Input<'_>, _out: &mut Out) {}
    fn draw(&self, frame: &mut Frame, _input: &Input<'_>) {
        frame.gradient(&[SKY_9, SKY_6, SKY_3, BLUE_5, BLUE_2, STONE_1]);
    }
    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood::PLAIN
    }
}
