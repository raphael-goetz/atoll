//! A travelling painter's shop. The editor and both customers draw from one
//! sheet. Only a finished piece placed on the shelf makes a separate copy.

mod cast;
mod easel;
mod editor;
mod room;
mod window;

use crate::{Input, Out, Scene, Side, Sound, art::workshop as art};
use atoll_tide::{Frame, Mood, Rect, ease};

use editor::{Cell, Editor, Picture};

/// Touch and keyboard focus area for the page, in canvas coordinates.
pub fn grid(w: i32, h: i32) -> Rect {
    let stacked = w < 290 || h > w;
    let cell = if stacked {
        ((w - 28) / 16).min((h * 57 / 100 - 88) / 16).clamp(8, 11)
    } else {
        ((h * 57 / 100 - 36) / 16).min((w - 178) / 16).clamp(6, 12)
    };
    let side = cell * 16;
    let y = if stacked {
        (h / 4).min(h - side - 78)
    } else {
        (h * 54 / 100 - side / 2 - 13).max(h / 4)
    };
    Rect::new((w - side) / 2, y.max(7), side, side)
}

#[derive(Clone, Copy)]
struct Layout {
    grid: Rect,
    stacked: bool,
    small: bool,
    feet: i32,
    artist: i32,
    customer: i32,
    pots: Rect,
}

impl Layout {
    fn new(w: i32, h: i32) -> Self {
        let grid = grid(w, h);
        let stacked = w < 290 || h > w;
        let small = w < 395 || h < 240;
        let pitch = ((grid.w + 36) / 13).clamp(10, (w / 13).clamp(10, 15));
        let pots = Rect::new((w - pitch * 13) / 2, grid.bottom() + 6, pitch * 13, 16);
        let (artist, customer, feet) = if stacked {
            (w / 2 - 50, w / 2 + 54, (pots.bottom() + 68).min(h - 4))
        } else {
            let artist = grid.x - if small { 25 } else { 37 };
            let customer = (grid.right() + if small { 51 } else { 67 }).min(w - 26);
            (artist, customer, (pots.bottom() + 12).min(h - 6))
        };
        Self {
            grid,
            stacked,
            small,
            feet,
            artist,
            customer,
            pots,
        }
    }

    fn point(self, input: &Input<'_>) -> Option<Cell> {
        let (x, y) = input.pointer?;
        if !inside(input) || !self.grid.contains(x, y) {
            return None;
        }
        let size = self.grid.w / 16;
        Some(((x - self.grid.x) / size, (y - self.grid.y) / size))
    }

    fn pot_hit(self, input: &Input<'_>) -> Option<usize> {
        let (x, y) = input.pointer?;
        (inside(input) && self.pots.contains(x, y))
            .then(|| ((x - self.pots.x) / (self.pots.w / 13)) as usize)
    }
}

fn inside(input: &Input<'_>) -> bool {
    input.calm || (0.12..=0.88).contains(&input.at)
}

/// Create a fresh painting session.
pub fn new() -> Box<dyn Scene> {
    Box::new(Workshop::new())
}

struct Workshop {
    layout: Layout,
    report_grid: bool,
    edit: Editor,
    keepsake: Picture,
    displayed: bool,
    arrival: f32,
    guest: usize,
}

impl Workshop {
    fn new() -> Self {
        Self {
            layout: Layout::new(480, 270),
            report_grid: true,
            edit: Editor::new(),
            keepsake: Picture::EMPTY,
            displayed: false,
            arrival: 3.,
            guest: 0,
        }
    }

    fn pause(&self, input: &Input<'_>) -> f32 {
        if input.calm {
            4.
        } else if self.edit.demo {
            (input.time.rem_euclid(16.) - 4.).max(0.)
        } else {
            self.edit.idle
        }
    }
}

impl Scene for Workshop {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.layout = Layout::new(w, h);
        self.report_grid = true;
        self.edit.end_stroke();
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        if self.report_grid {
            let Rect { x, y, w, h } = self.layout.grid;
            out.tell("grid", format!("{x},{y},{w},{h}"));
            self.report_grid = false;
        }
        self.edit.step(self.layout, input, out);
        if input.calm {
            return;
        }
        let pause = self.pause(input);
        if pause < 0.1 {
            self.displayed = false;
            self.arrival = 3.;
        }
        if pause >= 7.5 && !self.displayed && self.edit.paper != Picture::EMPTY {
            self.displayed = true;
            self.keepsake = self.edit.paper;
            self.arrival = 0.;
            out.sound(Sound::Sparkle);
        }
        if self.arrival < 1.2 && self.arrival + input.dt >= 1.2 {
            self.guest = (self.guest + 1) % 3;
        }
        self.arrival = (self.arrival + input.dt).min(3.);
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let t = if input.calm { 0. } else { input.time };
        let pause = self.pause(input);
        let l = self.layout;
        let distance = if inside(input) {
            0.
        } else {
            1. - ease::smooth(input.at.min(1. - input.at) / 0.12)
        };
        if distance < 1. {
            room::draw(frame, l, t, &self.keepsake, distance);
            easel::draw(frame, l, input, &self.edit);
            cast::draw(frame, self, input, t, pause);
        } else {
            frame.clear(atoll_tide::ink::BLUE_1);
        }
        if distance > 0. {
            window::through(frame, l, t, distance);
        }
    }

    fn mood(&self, _input: &Input<'_>) -> Mood {
        Mood {
            shade: [0.74, 0.66, 0.9],
            lamp: [1.2, 1.12, 1.01],
            ..Mood::PLAIN
        }
    }
}

#[cfg(test)]
mod tests;
