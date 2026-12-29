//! tern owns this scene.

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
        frame.gradient(&[BLUE_1, BLUE_5, INDIGO_13, MAGENTA_5, INDIGO_6, BLUE_3]);
    }
    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood::PLAIN
    }
}
