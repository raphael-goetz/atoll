//! The visitor and the painter share a single sheet of paper.

use std::collections::VecDeque;

use atoll_tide::{
    Ink, Rect,
    ease::{lerp, smooth, span},
    ink::*,
};

use super::{Layout, art};
use crate::{Input, Out, Sound};

pub(super) const PAINT: [Ink; 13] = [
    WHITE_2, GOLD_2, ORANGE_2, RED_7, PINK_7, VIOLET_15, INDIGO_12, BLUE_18, TEAL_3, TEAL_1,
    LEAF_7, INDIGO_1, 0,
];
const CHOICES: [&str; 6] = [
    "A sword with a bright blue blade.",
    "A lantern with a golden flame.",
    "A coral fish with striped fins.",
    "A slice of cake with a cherry on top.",
    "A cluster of blue crystals.",
    "A wizard’s hat with a gold star.",
];
const HISTORY: usize = 32;
pub(super) type Cell = (i32, i32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Picture(pub [Ink; 256]);

impl Picture {
    pub(super) const EMPTY: Self = Self([0; 256]);

    pub(super) fn item(index: usize) -> Self {
        let mut picture = Self::EMPTY;
        picture.0.copy_from_slice(art::ITEMS.at(index).pixels());
        picture
    }

    pub(super) fn get(&self, x: i32, y: i32) -> Ink {
        self.0[(y * 16 + x) as usize]
    }

    pub(super) fn bounds(&self) -> Rect {
        let (mut l, mut r, mut t, mut b) = (16, 0, 16, 0);
        for (i, &ink) in self.0.iter().enumerate() {
            if ink != 0 {
                let (x, y) = (i as i32 % 16, i as i32 / 16);
                l = l.min(x);
                r = r.max(x + 1);
                t = t.min(y);
                b = b.max(y + 1);
            }
        }
        Rect::new(l, t, (r - l).max(0), (b - t).max(0))
    }

    pub(super) fn fits_as_hat(&self) -> bool {
        let r = self.bounds();
        r.w >= 5 && r.w >= r.h * 2
    }

    // Sample on the longer axis. Rounding in grid space makes both endpoints
    // inclusive and gives the same set of cells in either direction.
    fn stroke(&mut self, a: Cell, b: Cell, ink: Ink, mirror: bool) {
        let n = (a.0 - b.0).abs().max((a.1 - b.1).abs()).max(1);
        for i in 0..=n {
            let at = |a, b| (a * (n - i) + b * i + n / 2) / n;
            let x = at(a.0, b.0);
            let y = at(a.1, b.1);
            self.0[(y * 16 + x) as usize] = ink;
            if mirror {
                self.0[(y * 16 + 15 - x) as usize] = ink;
            }
        }
    }
}

pub(super) struct Editor {
    pub paper: Picture,
    pub colour: usize,
    slide_from: f32,
    colour_age: f32,
    pub selected: Option<i32>,
    pub mirror: bool,
    pub cursor: Cell,
    pub keyboard: bool,
    pub demo: bool,
    pub tip: Option<Cell>,
    pub idle: f32,
    history: VecDeque<Picture>,
    last: Option<Cell>,
    pointer: Option<(i32, i32)>,
    saved: bool,
    drawing: bool,
}

impl Editor {
    pub(super) fn new() -> Self {
        let mut editor = Self {
            paper: Picture::EMPTY,
            colour: 0,
            slide_from: 0.,
            colour_age: 1.,
            selected: Some(0),
            mirror: false,
            cursor: (7, 7),
            keyboard: false,
            demo: true,
            tip: None,
            idle: 0.,
            history: VecDeque::with_capacity(HISTORY),
            last: None,
            pointer: None,
            saved: false,
            drawing: false,
        };
        editor.demonstrate(0.);
        editor
    }

    pub(super) fn end_stroke(&mut self) {
        self.last = None;
        self.drawing = false;
        self.saved = false;
    }

    // Sample the current position when a second tap interrupts the slide.
    // Only the height bounces, so a long jump never frames the wrong pot.
    pub(super) fn selection(&self, calm: bool) -> (f32, f32) {
        let progress = if calm {
            1.
        } else {
            span(self.colour_age, 0., 0.22)
        };
        let x = lerp(self.slide_from, self.colour as f32, smooth(progress));
        (x, 4. * progress * (1. - progress))
    }

    fn remember(&mut self) {
        if self.history.len() >= HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(self.paper);
    }

    fn replace(&mut self, picture: Picture, out: &mut Out) {
        if picture != self.paper {
            self.remember();
            self.paper = picture;
        }
        self.idle = 0.;
        if self.paper != Picture::EMPTY {
            out.tell("held", "The customer holds your drawing");
        }
    }

    fn mark(&mut self, cell: Cell, out: &mut Out) {
        let mut next = self.paper;
        next.stroke(
            self.last.unwrap_or(cell),
            cell,
            PAINT[self.colour],
            self.mirror,
        );
        if next != self.paper {
            if !self.saved {
                self.remember();
                self.saved = true;
                out.sound(Sound::Plop);
                if next != Picture::EMPTY {
                    out.tell("held", "The customer holds your drawing");
                }
            }
            if next == Picture::EMPTY {
                out.tell("held", "The canvas is empty.");
            }
            self.selected = None;
            self.paper = next;
        }
        self.last = Some(cell);
        self.cursor = cell;
        self.idle = 0.;
    }

    fn control(&mut self, name: &str, value: i32, out: &mut Out) {
        if name == "focus" {
            self.keyboard = value != 0;
            return;
        }
        self.end_stroke();
        match (name, value) {
            ("colour", 0..=12) => {
                self.slide_from = self.selection(false).0;
                self.colour = value as usize;
                self.colour_age = 0.;
            }
            ("mirror", 0..=1) => self.mirror = value == 1,
            ("item", 0..=5) => {
                self.replace(Picture::item(value as usize), out);
                self.selected = Some(value);
                out.tell("item", CHOICES[value as usize]);
                out.sound(Sound::Chime);
            }
            ("clear", _) => {
                self.selected = None;
                self.replace(Picture::EMPTY, out);
                out.tell("held", "The canvas is empty.");
            }
            ("undo", _) => {
                if let Some(previous) = self.history.pop_back() {
                    self.paper = previous;
                    self.selected = None;
                    self.idle = 0.;
                    out.tell(
                        "held",
                        if previous == Picture::EMPTY {
                            "The canvas is empty."
                        } else {
                            "The customer holds your drawing"
                        },
                    );
                }
            }
            ("move", 0..=3) => {
                let (dx, dy) = [(-1, 0), (0, -1), (1, 0), (0, 1)][value as usize];
                self.cursor.0 = (self.cursor.0 + dx).clamp(0, 15);
                self.cursor.1 = (self.cursor.1 + dy).clamp(0, 15);
                self.keyboard = true;
            }
            ("paint", _) => {
                self.keyboard = true;
                self.mark(self.cursor, out);
                self.end_stroke();
            }
            _ => return,
        }
        self.demo = false;
        self.tip = None;
    }

    fn demonstrate(&mut self, t: f32) {
        // Trace the upper contour, work back along the blue edge and lay
        // down the white highlight last. The ink itself lives in the sample.
        #[rustfmt::skip]
        const BLADE: &[Cell] = &[
            (8,5), (9,4), (10,3), (11,2), (12,1), (13,1), (14,0),
            (15,0), (15,1), (15,2), (15,3), (14,4), (13,5), (12,5),
            (11,5), (12,4), (13,4), (14,3), (13,3), (14,2), (14,1),
            (13,2), (12,2), (12,3), (11,3), (11,4), (10,4), (10,5), (9,5),
        ];
        let count = ((t * 10.) as usize).min(BLADE.len());
        let unfinished = &BLADE[count..];
        self.paper = Picture::item(0);
        self.tip = unfinished.first().copied();
        for &(x, y) in unfinished {
            self.paper.0[(16 * y + x) as usize] = 0;
        }
    }

    pub(super) fn brush_ink(&self) -> Ink {
        self.tip
            .map_or(PAINT[self.colour], |(x, y)| Picture::item(0).get(x, y))
    }

    pub(super) fn step(&mut self, layout: Layout, input: &Input<'_>, out: &mut Out) {
        if !input.calm {
            if !self.demo {
                self.idle += input.dt;
            }
            self.colour_age = (self.colour_age + input.dt).min(1.);
        }
        if input.pointer.is_some() && self.pointer != input.pointer {
            self.keyboard = false;
        }
        self.pointer = input.pointer;
        for &(name, value) in input.said {
            self.control(name, value, out);
        }
        let cell = layout.point(input);
        if input.tap {
            self.end_stroke();
            self.keyboard = false;
            if let Some(pot) = layout.pot_hit(input) {
                self.control("colour", pot as i32, out);
                out.tell("colour", pot.to_string());
                out.sound(Sound::Click);
            } else if let Some(item) = layout.item_hit(input) {
                self.control("item", item, out);
                out.tell("preset", item.to_string());
            } else if cell.is_some() {
                self.drawing = true;
                self.demo = false;
                self.tip = None;
            }
        }
        if self.drawing {
            if let Some(point) = cell {
                self.mark(point, out);
            } else {
                if let (Some(last), Some(pointer)) = (self.last, input.pointer) {
                    self.mark(layout.stroke_exit(last, pointer), out);
                }
                // Leaving the sheet breaks continuity without splitting undo.
                self.last = None;
            }
        }
        if !input.down {
            self.end_stroke();
        }
        if input.calm {
            self.colour_age = 1.;
        }
        if self.demo {
            self.demonstrate(if input.calm {
                10.
            } else {
                input.time.rem_euclid(16.)
            });
        }
    }
}
