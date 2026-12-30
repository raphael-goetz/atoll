//! A travelling painter's shop. The editor and both customers draw from one
//! sheet. Only a finished piece placed on the shelf makes a separate copy.

mod cast;
mod easel;
mod editor;
mod item;
mod people;
mod room;
mod window;

use crate::{Input, Out, Scene, Side, Sound, art::workshop as art};
use atoll_tide::{Frame, Mood, Rect};

use editor::{Cell, Editor, Picture};

/// Touch and keyboard focus area for the page, in canvas coordinates.
pub fn grid(w: i32, h: i32) -> Rect {
    let tall = h > w + 35;
    let wide = w >= 300 && h >= 154 && !tall;
    let (space_x, space_y) = if tall {
        (w - 24, h - 95)
    } else if wide {
        (w - 177, h - 49)
    } else if w >= 180 {
        (w - 100, h - 52)
    } else {
        (w - 64, h - 32)
    };
    let cell = (space_x.min(space_y) / 16).clamp(3, 12);
    let side = cell * 16;
    let x = if tall || wide {
        (w - side) / 2
    } else {
        (w - side) / 2 - 9
    };
    let y = if wide {
        (h - side - 24) / 2
    } else if tall {
        (h - side - 40) / 2
    } else {
        ((h - side) / 2 + 1).max(19)
    };
    Rect::new(x, y, side, side)
}

#[derive(Clone, Copy)]
struct Layout {
    grid: Rect,
    stacked: bool,
    wide: bool,
    feet: i32,
    artist: i32,
    customer: i32,
    head: i32,
    pots: Rect,
    frames: Rect,
}

impl Layout {
    fn new(w: i32, h: i32) -> Self {
        let grid = grid(w, h);
        let stacked = h > w + 35;
        let wide = w >= 300 && h >= 154 && !stacked;
        let cx = grid.x + grid.w / 2;
        let pitch = if wide {
            ((grid.w + 23) / 13).min(15)
        } else if stacked {
            ((w - 10) / 13).min(13)
        } else if w < 180 {
            ((grid.w + 6) / 13).max(4)
        } else {
            ((grid.w + 14) / 13).clamp(5, 10)
        };
        let margin = if wide || stacked {
            7
        } else if w >= 180 {
            5
        } else {
            3
        };
        let pots = Rect::new(
            cx - pitch * 13 / 2,
            grid.bottom() + margin,
            pitch * 13,
            pitch,
        );
        let feet = if stacked {
            (pots.bottom() + 64).min(h - 6)
        } else if wide {
            h - 16
        } else {
            (h - 9).max(pots.bottom() + 1).min(h - 3)
        };
        let head = if wide {
            32
        } else if stacked {
            // A whole item and a jumping visitor must fit below the belt.
            ((feet - pots.bottom() - 12) / 2).min(w / 6).clamp(14, 24)
        } else if w >= 180 {
            22
        } else {
            14
        };
        let (artist, customer) = if stacked {
            let inset = head * 5 / 6 + 3;
            ((w / 2 - 47).max(inset), (w / 2 + 49).min(w - inset))
        } else if wide {
            ((grid.x - 37).max(21), (grid.right() + 71).min(w - 26))
        } else if w >= 180 {
            (
                (grid.x / 2).max(grid.x - 38),
                (grid.right() + 40).min(w - 20),
            )
        } else {
            (((grid.x - 3) / 2).max(8), w - 13)
        };
        let frames = if wide {
            // Leave a clear bay for the lantern between the rack and easel.
            let slot = if grid.x < 112 { 20 } else { 24 };
            let x = ((grid.x - 64 - slot * 3) / 2).max(4);
            Rect::new(x, (feet - 128).max(18), slot * 3, slot * 2)
        } else {
            let slot = if w >= 180 && grid.y >= 25 { 20 } else { 18 };
            Rect::new(
                (w - slot * 6) / 2,
                (grid.y - slot - margin - 1).max(0),
                slot * 6,
                slot,
            )
        };
        Self {
            grid,
            stacked,
            wide,
            feet,
            artist,
            customer,
            head,
            pots,
            frames,
        }
    }

    fn item_slot(self, index: i32) -> Rect {
        let columns = if self.wide { 3 } else { 6 };
        let pitch = self.frames.w / columns;
        Rect::new(
            self.frames.x + (index % columns) * pitch,
            self.frames.y + (index / columns) * pitch,
            pitch,
            pitch,
        )
    }

    fn item_hit(self, input: &Input<'_>) -> Option<i32> {
        let (x, y) = input.pointer?;
        (0..6).find(|&index| self.item_slot(index).contains(x, y))
    }

    fn point(self, input: &Input<'_>) -> Option<Cell> {
        let (x, y) = input.pointer?;
        if !self.grid.contains(x, y) {
            return None;
        }
        let size = self.grid.w / 16;
        Some(((x - self.grid.x) / size, (y - self.grid.y) / size))
    }

    // A fast drag can cross the edge between input samples. Cut the last
    // segment at the first side it reaches, even on a diagonal.
    fn stroke_exit(self, (x, y): Cell, pointer: (i32, i32)) -> Cell {
        let size = (self.grid.w / 16) as f32;
        let x = x as f32 + 0.5;
        let y = y as f32 + 0.5;
        let dx = (pointer.0 as f32 - self.grid.x as f32) / size - x;
        let dy = (pointer.1 as f32 - self.grid.y as f32) / size - y;
        let reach = |start: f32, delta: f32| {
            if delta > 0. {
                (16. - start) / delta
            } else if delta < 0. {
                -start / delta
            } else {
                1.
            }
        };
        let t = reach(x, dx).min(reach(y, dy));
        let end = |v: f32| v.clamp(0., 15.) as i32;
        (end(x + dx * t), end(y + dy * t))
    }

    fn pot_hit(self, input: &Input<'_>) -> Option<usize> {
        let (x, y) = input.pointer?;
        (self.pots.contains(x, y)).then(|| ((x - self.pots.x) / (self.pots.w / 13)) as usize)
    }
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
            (input.time.rem_euclid(16.) - 3.1).max(0.)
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
        room::draw(frame, l, t);
        let age = if input.calm { 3. } else { self.arrival };
        item::shelf(frame, l, &self.keepsake, age);
        easel::draw(frame, l, input, &self.edit);
        cast::draw(frame, self, age, t, pause);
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
