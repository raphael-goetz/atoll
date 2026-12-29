//! A renderer is created on demand, once per visible canvas. The JS call
//! boundary isolates a WebAssembly trap to the scene that triggered it.

use super::{
    Result,
    scroll::Grid,
    view::{Pointer, Subject, Tick, View},
    wipe,
};
use crate::folk;
use crate::{Input, Out, SCENES, Scene, Side, scene};
use atoll_tide::{Font, Frame, Mood, Screen, ink};
use js_sys::{Function, Reflect, Uint8ClampedArray};
use std::{
    cell::{Ref, RefCell},
    rc::Rc,
};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlImageElement, ImageData};

pub(super) struct Artist {
    job: Rc<RefCell<Job>>,
    paint: Function,
}

#[derive(Default)]
struct Job {
    subject: Option<Subject>,
    grid: Grid,
    side: Side,
    time: f32,
    dt: f32,
    at: f32,
    paused: bool,
    cost: Option<f64>,
    pointer: Pointer,
    commands: Vec<(String, i32)>,
    out: Out,
}

impl Artist {
    pub(super) fn new(canvas: HtmlCanvasElement, still: Option<HtmlImageElement>) -> Self {
        let job = Rc::new(RefCell::new(Job::default()));
        let shared = job.clone();
        let mut renderer: Option<Renderer> = None;
        let mut still = still;
        // wasm32-unknown-unknown cannot unwind a Rust panic. Each view has
        // its own catchable entry point, including construction and resize.
        let paint = Closure::<dyn FnMut() -> Result<()>>::new(move || {
            let mut job = shared.borrow_mut();
            if renderer.is_none() {
                renderer = Some(Renderer::new(&canvas, job.grid, still.take())?);
            }
            renderer.as_mut().ok_or("renderer")?.draw(&canvas, &mut job)
        })
        .into_js_value()
        .unchecked_into();
        Self { job, paint }
    }

    pub(super) fn draw(&self, view: &View, tick: &Tick<'_>) -> Result<()> {
        {
            let mut job = self.job.borrow_mut();
            job.subject = Some(view.subject);
            job.grid = view.grid;
            job.side = view.side;
            job.at = view.at;
            job.time = view.time;
            job.paused = tick.paused || !view.visible();
            job.dt = if job.paused { 0.0 } else { tick.dt };
            job.cost = tick.debug.then_some(tick.cost);
            job.pointer = view.pointer;
            job.commands.clone_from(&view.commands);
            job.out.clear();
        }
        self.paint.call0(&JsValue::UNDEFINED)?;
        Ok(())
    }

    pub(super) fn output(&self) -> Ref<'_, Out> {
        Ref::map(self.job.borrow(), |job| &job.out)
    }
}

struct Surface {
    frame: Frame,
    image: ImageData,
    data: Uint8ClampedArray,
    pixels: Vec<u8>,
}

impl Surface {
    fn new(canvas: &HtmlCanvasElement, ctx: &CanvasRenderingContext2d, grid: Grid) -> Result<Self> {
        let Grid { w, h, .. } = grid;
        canvas.set_width(w as u32);
        canvas.set_height(h as u32);
        let image = ctx.create_image_data_with_sw_and_sh(f64::from(w), f64::from(h))?;
        // ImageData::data returns a copy. Keep the actual JS typed array and
        // reuse the ImageData so each frame takes a single bulk transfer.
        let data = Reflect::get(&image, &"data".into())?.dyn_into()?;
        Ok(Self {
            frame: Frame::new(w, h),
            image,
            data,
            pixels: vec![0; (w * h * 4) as usize],
        })
    }
}

struct Live {
    index: usize,
    scene: Box<dyn Scene>,
    screen: Screen,
    time: f32,
    at: f32,
}

struct Cut {
    effect: usize,
    reverse: bool,
    age: f32,
    previous: Option<Live>,
    snapshot: Vec<u8>,
    scratch: Vec<u8>,
}

impl Cut {
    fn composite(&mut self, surface: &mut Surface, job: &Job) {
        let w = job.grid.w;
        let t = (self.age / 0.9).clamp(0.0, 1.0);
        if let Some(old) = &mut self.previous {
            let input = Input {
                time: old.time,
                dt: job.dt,
                at: old.at,
                side: job.side,
                ..Input::default()
            };
            surface.frame.clear(ink::BLUE_1);
            old.scene.draw(&mut surface.frame, &input);
            old.screen
                .show(&surface.frame, &old.scene.mood(&input), &mut self.scratch);
            old.time += job.dt;
        } else {
            // A second selection mid-cut starts from the exact visible mix.
            self.scratch.copy_from_slice(&self.snapshot);
        }
        if self.reverse {
            wipe::join(&mut surface.pixels, &self.scratch, w, self.effect, 1.0 - t);
        } else if self.effect == wipe::OPEN {
            wipe::join(&mut surface.pixels, &self.scratch, w, wipe::OPEN, t);
        } else {
            wipe::join(&mut self.scratch, &surface.pixels, w, self.effect, t);
            std::mem::swap(&mut self.scratch, &mut surface.pixels);
        }
        self.age += job.dt;
    }
}

struct Renderer {
    ctx: CanvasRenderingContext2d,
    surface: Surface,
    live: Option<Live>,
    cut: Option<Cut>,
    figure_screen: Option<Screen>,
    react: f32,
}

impl Renderer {
    fn new(
        canvas: &HtmlCanvasElement,
        grid: Grid,
        still: Option<HtmlImageElement>,
    ) -> Result<Self> {
        let ctx: CanvasRenderingContext2d =
            canvas.get_context("2d")?.ok_or("canvas 2d")?.dyn_into()?;
        let surface = Surface::new(canvas, &ctx, grid)?;
        let mut cut = None;
        if let Some(img) = still
            && img.complete()
            && img.natural_width() > 0
        {
            let (w, h) = (f64::from(grid.w), f64::from(grid.h));
            let (iw, ih) = (
                f64::from(img.natural_width()),
                f64::from(img.natural_height()),
            );
            let zoom = (w / iw).max(h / ih);
            ctx.set_image_smoothing_enabled(false);
            ctx.draw_image_with_html_image_element_and_dw_and_dh(
                &img,
                (w - iw * zoom) / 2.0,
                (h - ih * zoom) / 2.0,
                iw * zoom,
                ih * zoom,
            )?;
            let snapshot = ctx.get_image_data(0., 0., w, h)?.data().0;
            cut = Some(Cut {
                effect: wipe::OPEN,
                reverse: false,
                age: 0.0,
                previous: None,
                scratch: vec![0; snapshot.len()],
                snapshot,
            });
        }
        Ok(Self {
            ctx,
            surface,
            live: None,
            cut,
            figure_screen: None,
            react: 0.0,
        })
    }

    fn switch(&mut self, index: usize, job: &Job) -> Result<()> {
        if self.live.as_ref().is_some_and(|live| live.index == index) {
            return Ok(());
        }
        if let Some(old) = self.live.take()
            && !job.paused
        {
            let reverse = index < old.index;
            // The six inventory slots all use the same travelling block
            // turn. Reversing the selection reverses the wave of tiles.
            let effect = wipe::BLOCKS;
            let (previous, snapshot) = if self.cut.is_none() {
                (Some(old), Vec::new())
            } else {
                (None, self.surface.pixels.clone())
            };
            self.cut = Some(Cut {
                effect,
                reverse,
                age: 0.,
                previous,
                snapshot,
                scratch: vec![0; self.surface.pixels.len()],
            });
        }
        let mut scene = scene(SCENES[index]).ok_or("unknown scene")?;
        scene.resize(job.grid.w, job.grid.h, job.side);
        self.live = Some(Live {
            index,
            scene,
            screen: Screen::new(),
            time: 0.,
            at: job.at,
        });
        Ok(())
    }

    fn draw(&mut self, canvas: &HtmlCanvasElement, job: &mut Job) -> Result<()> {
        let Grid { w, h, .. } = job.grid;
        if (w, h) != (self.surface.frame.w(), self.surface.frame.h()) {
            self.surface = Surface::new(canvas, &self.ctx, job.grid)?;
            self.cut = None;
            if let Some(live) = &mut self.live {
                live.scene.resize(w, h, job.side);
            }
        }
        if job.paused {
            self.cut = None;
        }
        let subject = job.subject.ok_or("subject")?;
        let name = subject.name();
        let pointer = job.pointer.point.map(|(x, y)| job.grid.point(x, y));
        if let Subject::Scene(index) = subject {
            self.switch(index, job)?;
            let live = self.live.as_mut().ok_or("scene")?;
            let said: Vec<_> = job
                .commands
                .iter()
                .map(|(key, n)| (key.as_str(), *n))
                .collect();
            let input = Input {
                time: job.time,
                dt: job.dt,
                at: job.at,
                side: job.side,
                // A zero time step freezes a match, including its trial.
                // The arena's calm path finishes a requested test in one
                // step. Other scenes keep their exact frozen pose.
                calm: job.paused && name == "arena",
                said: &said,
                pointer,
                down: job.pointer.down,
                tap: job.pointer.tap,
            };
            live.scene.step(&input, &mut job.out);
            live.time = job.time;
            live.at = job.at;
            let frame = &mut self.surface.frame;
            frame.clear(ink::BLUE_1);
            live.scene.draw(frame, &input);
            if let Some(ms) = job.cost {
                let text = format!("{name} {:.2}  {ms:.1}MS", job.at);
                frame.rect(2, h - 11, Font::Small.width(&text) + 6, 9, ink::STONE_1);
                frame.text(Font::Small, 5, h - 9, &text, ink::WHITE_3);
            }
            live.screen
                .show(frame, &live.scene.mood(&input), &mut self.surface.pixels);
        } else {
            self.react = if job.pointer.tap {
                0.6
            } else {
                (self.react - job.dt).max(0.0)
            };
            let frame = &mut self.surface.frame;
            frame.clear(0);
            folk::figure(frame, name, job.time, pointer, self.react > 0.0);
            self.figure_screen.get_or_insert_with(Screen::new).show(
                frame,
                &Mood::PLAIN,
                &mut self.surface.pixels,
            );
        }
        if let Some(cut) = &mut self.cut {
            cut.composite(&mut self.surface, job);
            if cut.age >= 0.9 {
                self.cut = None;
            }
        }
        self.surface.data.copy_from(&self.surface.pixels);
        self.ctx.put_image_data(&self.surface.image, 0., 0.)
    }
}
