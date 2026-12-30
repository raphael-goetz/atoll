//! A frame in the document. Observation and event handling stay light until
//! this box wins one of the three drawing slots.

use super::{
    Result,
    paint::Artist,
    scroll::{Grid, Progress},
};
use crate::folk;
use crate::{Out, SCENES, Side};
use std::cell::Ref;
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, HtmlElement, HtmlImageElement, Window};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Subject {
    Scene(usize),
    Figure(&'static str),
}

impl Subject {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Scene(i) => SCENES[i],
            Self::Figure(name) => name,
        }
    }
    fn size(self) -> Option<(i32, i32)> {
        match self {
            Self::Scene(_) => None,
            Self::Figure(name) => folk::figure_size(name),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Pointer {
    pub point: Option<(f64, f64)>,
    pub down: bool,
    pub tap: bool,
    pub release: Option<(i32, i32)>,
    pub orbit: Option<(i32, i32)>,
    pub clear_after_tap: bool,
}

pub(super) struct View {
    pub element: HtmlElement,
    pub meter: super::meter::Meter,
    pub stage: bool,
    pub subject: Subject,
    pub ratio: f64,
    pub pointer: Pointer,
    pub grid: Grid,
    pub resize: bool,
    pub dirty: bool,
    reaction_until: f32,
    pub commands: Vec<(String, i32)>,
    pub side: Side,
    pub at: f32,
    pub time: f32,
    pub failed: bool,
    progress: Progress,
    canvas: HtmlCanvasElement,
    poster: Option<HtmlImageElement>,
    artist: Option<Artist>,
    live: bool,
}

impl View {
    pub(super) fn new(element: HtmlElement) -> Result<Option<Self>> {
        let subject = if let Some(name) = element.get_attribute("data-view") {
            let Some(i) = SCENES.iter().position(|&id| id == name) else {
                return Ok(None);
            };
            Subject::Scene(i)
        } else if let Some(name) = element.get_attribute("data-figure") {
            let Some(&name) = folk::FIGURES.iter().find(|&&id| id == name) else {
                return Ok(None);
            };
            Subject::Figure(name)
        } else {
            return Ok(None);
        };
        let side = match element.get_attribute("data-side").as_deref() {
            Some("left") => Side::Left,
            Some("right") => Side::Right,
            Some("bottom") => Side::Bottom,
            Some("top") => Side::Top,
            _ => Side::Middle,
        };
        let progress = Progress::parse(element.get_attribute("data-at").as_deref());
        let stage = element.has_attribute("data-stage");
        let poster = if stage {
            element
                .query_selector("picture img[data-picture=title]")?
                .and_then(|el| el.dyn_into().ok())
        } else {
            None
        };
        if let Some((w, h)) = subject.size() {
            element.style().set_property("--w", &w.to_string())?;
            element.style().set_property("--h", &h.to_string())?;
        }
        let canvas: HtmlCanvasElement = element
            .owner_document()
            .ok_or("document")?
            .create_element("canvas")?
            .dyn_into()?;
        canvas.set_attribute("aria-hidden", "true")?;
        // A dormant canvas must not extend the document by its default
        // 300 × 150 box while the neighbouring still is showing.
        canvas.set_width(1);
        canvas.set_height(1);
        let style = canvas.style();
        for (name, value) in [
            ("position", "absolute"),
            ("left", "0"),
            ("top", "0"),
            ("pointer-events", "none"),
            ("image-rendering", "pixelated"),
            ("max-width", "none"),
            ("visibility", "hidden"),
        ] {
            style.set_property(name, value)?;
        }
        element.append_child(&canvas)?;
        Ok(Some(Self {
            element,
            meter: super::meter::Meter::default(),
            stage,
            subject,
            ratio: 0.0,
            pointer: Pointer::default(),
            grid: Grid::default(),
            resize: true,
            dirty: true,
            reaction_until: 0.,
            commands: Vec::new(),
            side,
            at: 0.5,
            time: 0.0,
            failed: false,
            progress,
            canvas,
            poster,
            artist: None,
            live: false,
        }))
    }

    fn closing(&self) -> bool {
        self.subject.name() == "dawn" && self.progress == Progress::Scroll
    }

    pub(super) fn visible(&self) -> bool {
        self.ratio >= 1.0 / 3.0
    }

    pub(super) fn needs_frame(&self) -> bool {
        self.dirty || self.resize || !self.commands.is_empty()
    }

    pub(super) fn priority(&self) -> u8 {
        if self.pointer.down || self.pointer.tap || !self.commands.is_empty() {
            4
        } else if self.stage || self.time < self.reaction_until {
            3
        } else if self.pointer.point.is_some() {
            2
        } else {
            u8::from(matches!(self.subject, Subject::Scene(_)))
        }
    }

    pub(super) fn select(&mut self, scene: usize) {
        if self.subject != Subject::Scene(scene) {
            self.subject = Subject::Scene(scene);
            self.time = 0.0;
            self.reaction_until = 0.;
            self.dirty = true;
            self.commands.clear();
            self.pointer = Pointer::default();
        }
    }

    pub(super) fn still(&mut self) -> Result<()> {
        if self.live {
            self.element.remove_attribute("data-live")?;
            self.canvas.style().set_property("visibility", "hidden")?;
            self.live = false;
            self.dirty = true;
        }
        Ok(())
    }

    pub(super) fn draw(&mut self, tick: &Tick<'_>) -> Result<bool> {
        if self.resize {
            let rect = self.element.get_bounding_client_rect();
            let w = rect.width() - 2. * f64::from(self.element.client_left());
            let h = rect.height() - 2. * f64::from(self.element.client_top());
            if w <= 0. || h <= 0. {
                return Ok(false);
            }
            let next = if self.stage || self.closing() {
                let grid = Grid::panorama(w, h, tick.phone);
                self.poster.as_ref().map_or(grid, |img| {
                    grid.poster(h, img.natural_width() as i32, img.natural_height() as i32)
                })
            } else {
                Grid::fit(
                    w,
                    h,
                    tick.window.device_pixel_ratio(),
                    tick.phone,
                    self.subject.size(),
                )
            };
            if self.grid != next {
                let style = self.canvas.style();
                for (name, value) in [
                    ("left", next.left),
                    ("top", next.top),
                    ("width", f64::from(next.w) * next.scale),
                    ("height", f64::from(next.h) * next.scale),
                ] {
                    style.set_property(name, &format!("{value}px"))?;
                }
                self.grid = next;
            }
            self.resize = false;
        }
        if self.artist.is_none() {
            self.artist = Some(Artist::new(self.canvas.clone()));
        }
        if self.progress == Progress::Scroll {
            let rect = self.element.get_bounding_client_rect();
            self.at = if self.closing() {
                super::scroll::greeting(self.at, rect.top(), rect.height(), tick.height, tick.dt)
            } else {
                self.progress
                    .at(self.time, rect.top(), rect.height(), tick.height)
            };
        } else {
            // The first browser pose and the exported panorama share the
            // middle camera, before any cursor drift or scrolling begins.
            let phase = if self.stage && self.subject.name() == "title" {
                7.
            } else {
                0.
            };
            self.at = self.progress.at(self.time + phase, 0., 0., tick.height);
        }
        let artist = self.artist.as_ref().ok_or("artist")?;
        artist.draw(self, tick)?;
        if self.visible() {
            self.time += tick.dt;
        }
        if self.pointer.tap && matches!(self.subject, Subject::Figure(_)) {
            // Reserve a slot for the full reaction even after the touch
            // has left the glass and hover no longer nominates this figure.
            self.reaction_until = self.time + 0.65;
        }
        if self.pointer.clear_after_tap {
            self.pointer = Pointer::default();
        }
        self.pointer.tap = false;
        self.dirty = false;
        self.commands.clear();
        if !self.live {
            self.canvas.style().set_property("visibility", "visible")?;
            self.element.set_attribute("data-live", "")?;
            self.live = true;
        }
        Ok(true)
    }

    pub(super) fn output(&self) -> Option<Ref<'_, Out>> {
        self.artist.as_ref().map(Artist::output)
    }
}

pub(super) struct Tick<'a> {
    pub now: f64,
    pub dt: f32,
    pub paused: bool,
    pub phone: bool,
    pub debug: bool,
    pub cost: f64,
    pub window: &'a Window,
    pub height: f64,
}
