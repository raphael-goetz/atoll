//! One logical canvas and one reusable browser ImageData. A second RGBA
//! surface is needed only for a transfer between neighbouring chapters.

use super::{
    Host, Result,
    audio::Audio,
    controls::Controls,
    element,
    scroll::{Grid, Section, View},
    wipe,
};
use crate::{Input, Out, SCENES, Scene, Side, scene};
use atoll_tide::{Font, Frame, Screen, ink};
use js_sys::{Reflect, Uint8ClampedArray};
use wasm_bindgen::JsCast;
use web_sys::{
    CanvasRenderingContext2d, Document, HtmlCanvasElement, HtmlImageElement, ImageData, Window,
};

struct Live {
    scene: Box<dyn Scene>,
    screen: Screen,
    time: f32,
}

pub(super) struct Canvas {
    pub node: HtmlCanvasElement,
    context: CanvasRenderingContext2d,
    pub grid: Grid,
    pub height: f64,
    image: ImageData,
    data: Uint8ClampedArray,
    frame: Frame,
    pixels: Vec<u8>,
    other: Vec<u8>,
    chapters: [Option<Live>; 9],
    sides: [Side; 9],
    out: Out,
    debug: bool,
    visible: bool,
    opening: Option<f32>,
}

fn surface(
    context: &CanvasRenderingContext2d,
    w: i32,
    h: i32,
) -> Result<(ImageData, Uint8ClampedArray)> {
    let image = context.create_image_data_with_sw_and_sh(f64::from(w), f64::from(h))?;
    // ImageData::data returns a copy. Hold the underlying JS view so that
    // every frame needs just one bulk transfer and no new JS buffer.
    let data = Reflect::get(&image, &"data".into())?.dyn_into()?;
    Ok((image, data))
}

impl Canvas {
    pub(super) fn new(doc: &Document, window: &Window) -> Result<Self> {
        let node: HtmlCanvasElement = element(doc, "world")?.dyn_into()?;
        let context: CanvasRenderingContext2d =
            node.get_context("2d")?.ok_or("canvas 2d")?.dyn_into()?;
        let (image, data) = surface(&context, 1, 1)?;
        let debug = window
            .location()
            .search()?
            .trim_start_matches('?')
            .split('&')
            .any(|p| p == "tide=1");
        Ok(Self {
            node,
            context,
            grid: Grid::fit(480.0, 270.0, 1.0),
            height: 270.0,
            image,
            data,
            frame: Frame::new(1, 1),
            pixels: Vec::new(),
            other: Vec::new(),
            chapters: Default::default(),
            sides: [Side::Left; 9],
            out: Out::default(),
            debug,
            visible: false,
            opening: None,
        })
    }

    pub(super) fn layout(
        &mut self,
        host: &Host,
        sections: &mut [Section; 9],
        y: f64,
    ) -> Result<()> {
        // The stylesheet measures 100lvh, independent of the phone toolbar.
        // Remove the physical-pixel correction while measuring the viewport.
        let style = self.node.style();
        for prop in ["width", "height", "left", "top"] {
            style.remove_property(prop)?;
        }
        let bounds = self.node.get_bounding_client_rect();
        let root = host.doc.document_element().ok_or("root")?;
        let width = f64::from(root.client_width()).max(1.0);
        self.height = bounds
            .height()
            .max(f64::from(root.client_height()))
            .max(1.0);
        let grid = Grid::fit(width, self.height, host.window.device_pixel_ratio());
        let tall = self.height > width;
        for (i, name) in SCENES.iter().enumerate() {
            let el = element(&host.doc, name)?;
            let rect = el.get_bounding_client_rect();
            let screen = el
                .query_selector(".words")?
                .map(|e| e.get_bounding_client_rect().height())
                .filter(|&n| n > 0.0)
                .unwrap_or(self.height);
            sections[i] = Section {
                top: y + rect.top(),
                travel: (rect.height() - screen).max(0.0),
            };
            let side = if tall { "data-side-tall" } else { "data-side" };
            self.sides[i] = match el.get_attribute(side).as_deref() {
                Some("left") => Side::Left,
                Some("right") => Side::Right,
                Some("bottom") => Side::Bottom,
                Some("middle") => Side::Middle,
                _ => Side::Top,
            };
        }
        let Grid {
            w,
            h,
            scale,
            left,
            top,
        } = grid;
        for (name, value) in [
            ("width", f64::from(w) * scale),
            ("height", f64::from(h) * scale),
            ("left", left),
            ("top", top),
        ] {
            style.set_property(name, &format!("{value}px"))?;
        }
        if self.frame.w() != w || self.frame.h() != h {
            self.node.set_width(w as u32);
            self.node.set_height(h as u32);
            (self.image, self.data) = surface(&self.context, w, h)?;
            self.frame = Frame::new(w, h);
            self.pixels.resize((w * h * 4) as usize, 0);
            self.other.resize(self.pixels.len(), 0);
            self.opening = None;
        }
        if grid != self.grid {
            for (i, live) in self.chapters.iter_mut().enumerate() {
                if let Some(live) = live {
                    live.scene.resize(w, h, self.sides[i]);
                }
            }
        }
        self.grid = grid;
        Ok(())
    }

    pub(super) fn hide(&mut self, doc: &Document) -> Result<()> {
        if self.visible {
            doc.document_element()
                .ok_or("root")?
                .remove_attribute("data-world")?;
            self.visible = false;
        }
        Ok(())
    }

    pub(super) fn reveal(&mut self, doc: &Document) -> Result<()> {
        if !self.visible {
            doc.document_element()
                .ok_or("root")?
                .set_attribute("data-world", "on")?;
            self.visible = true;
        }
        Ok(())
    }

    pub(super) fn open(&mut self, doc: &Document, view: View, paused: bool) -> Result<bool> {
        if view.index != 0 || view.at > 0.02 || paused {
            self.opening = None;
            return Ok(true);
        }
        if self.visible {
            return Ok(true);
        }
        let Some(el) = doc.query_selector("#title .still img")? else {
            return Ok(true);
        };
        let img: HtmlImageElement = el.dyn_into()?;
        if !img.complete() {
            return Ok(false);
        }
        if img.natural_width() == 0 {
            return Ok(true);
        }
        // Match object-fit:cover and the same centre crop as the still. Keep
        // those exact pixels on the near side of the opening waterline.
        let (w, h) = (f64::from(self.grid.w), f64::from(self.grid.h));
        let (iw, ih) = (
            f64::from(img.natural_width()),
            f64::from(img.natural_height()),
        );
        let zoom = (w / iw).max(h / ih);
        self.context.set_image_smoothing_enabled(false);
        self.context
            .draw_image_with_html_image_element_and_dw_and_dh(
                &img,
                (w - iw * zoom) / 2.0,
                (h - ih * zoom) / 2.0,
                iw * zoom,
                ih * zoom,
            )?;
        self.other = self.context.get_image_data(0., 0., w, h)?.data().0;
        self.opening = Some(0.0);
        Ok(true)
    }

    fn warm(&mut self, index: usize) -> Result<()> {
        if index < SCENES.len() && self.chapters[index].is_none() {
            let mut scene = scene(SCENES[index]).ok_or("scene")?;
            scene.resize(self.grid.w, self.grid.h, self.sides[index]);
            self.chapters[index] = Some(Live {
                scene,
                screen: Screen::new(),
                time: 0.0,
            });
        }
        Ok(())
    }

    pub(super) fn render(
        &mut self,
        view: View,
        dt: f32,
        cost: f64,
        controls: &mut Controls,
        audio: &mut Audio,
    ) -> Result<()> {
        for (i, slot) in self.chapters.iter_mut().enumerate() {
            if i.abs_diff(view.active()) > 1 {
                *slot = None;
            }
        }
        self.warm(view.index)?;
        if view.at >= 0.82 || view.blend > 0.0 {
            self.warm(view.index + 1)?;
        }
        if view.at <= 0.18 && view.index > 0 {
            self.warm(view.index - 1)?;
        }
        let pair = view.blend > 0.0;
        for i in view.index..=view.index + usize::from(pair) {
            let live = self.chapters[i].as_mut().ok_or("scene missing")?;
            let active = i == view.active();
            let at = if i == view.index { view.at } else { 0.0 };
            let side = self.sides[i];
            let said = controls.events(i, active);
            let step = if active { dt } else { 0.0 };
            let input = Input {
                at,
                side,
                dt: step,
                time: live.time,
                calm: false,
                said: &said,
                pointer: if active { controls.pointer } else { None },
                down: active && controls.down,
                tap: active && controls.tap,
            };
            self.out.clear();
            if active {
                live.scene.step(&input, &mut self.out);
                live.time += step;
            }
            self.frame.clear(ink::BLUE_1);
            live.scene.draw(&mut self.frame, &input);
            if self.debug {
                let text = format!("{} {:.2}  {:.1}MS", SCENES[i], at, cost);
                let top = self.grid.h - 11;
                self.frame
                    .rect(2, top, Font::Small.width(&text) + 6, 9, ink::STONE_1);
                self.frame
                    .text(Font::Small, 5, top + 2, &text, ink::WHITE_3);
            }
            let target = if i == view.index {
                &mut self.pixels
            } else {
                &mut self.other
            };
            live.screen
                .show(&self.frame, &live.scene.mood(&input), target);
            if active {
                controls.finish(i, &self.out)?;
                for &sound in &self.out.sounds {
                    audio.play(sound);
                }
            }
        }
        if pair {
            wipe::join(
                &mut self.pixels,
                &self.other,
                self.grid.w,
                view.index,
                view.blend,
            );
        } else if let Some(t) = self.opening {
            wipe::join(&mut self.pixels, &self.other, self.grid.w, wipe::OPEN, t);
            self.opening = (t < 1.0).then_some((t + dt / 0.85).min(1.0));
        }
        self.data.copy_from(&self.pixels);
        self.context.put_image_data(&self.image, 0., 0.)
    }
}
