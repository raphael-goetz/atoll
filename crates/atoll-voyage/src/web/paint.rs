//! A renderer is created on demand, once per visible canvas. The JS call
//! boundary isolates a WebAssembly trap to the scene that triggered it.

use super::{
    Result,
    scroll::Grid,
    view::{Pointer, Subject, Tick, View},
    wipe,
};
use crate::folk;
use crate::{Input, Out, SCENES, Scene, Side};
use atoll_tide::{Font, Frame, Mood, Screen, ink};
use js_sys::{Function, Reflect, Uint8ClampedArray};
use std::{
    cell::{Ref, RefCell},
    rc::Rc,
};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

pub(super) struct Artist {
    job: Rc<RefCell<Job>>,
    paint: Function,
}

#[derive(Default)]
struct Job {
    subject: Option<Subject>,
    stage: bool,
    grid: Grid,
    side: Side,
    time: f32,
    now: f64,
    dt: f32,
    at: f32,
    paused: bool,
    cost: Option<f64>,
    meter: Option<String>,
    pointer: Pointer,
    commands: Vec<(String, i32)>,
    out: Out,
}

impl Artist {
    pub(super) fn new(canvas: HtmlCanvasElement) -> Self {
        let job = Rc::new(RefCell::new(Job::default()));
        let shared = job.clone();
        let mut renderer: Option<Renderer> = None;
        // wasm32-unknown-unknown cannot unwind a Rust panic. Each view has
        // its own catchable entry point, including construction and resize.
        let paint = Closure::<dyn FnMut() -> Result<()>>::new(move || {
            let mut job = shared.borrow_mut();
            if renderer.is_none() {
                renderer = Some(Renderer::new(&canvas, job.grid)?);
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
            job.stage = view.stage;
            job.grid = view.grid;
            job.side = view.side;
            job.at = view.at;
            job.time = view.time;
            job.now = tick.now;
            job.paused = tick.paused || !view.visible();
            job.dt = if job.paused { 0.0 } else { tick.dt };
            job.cost = tick.debug.then_some(tick.cost);
            job.meter = (tick.debug && view.stage).then(|| view.meter.label());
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
}

// Freeze the last *presented* pixels, including any interrupted turn. A
// replacement selection never revives a scene from before the last press.
struct Cut {
    reverse: bool,
    start: f64,
    snapshot: Vec<u8>,
    scratch: Vec<u8>,
}

impl Cut {
    fn composite(&mut self, surface: &mut Surface, job: &Job) -> bool {
        let t = wipe::progress(job.now - self.start);
        if t >= 1. {
            return true;
        }
        if self.reverse {
            wipe::join(
                &mut surface.pixels,
                &self.snapshot,
                job.grid.w,
                wipe::BLOCKS,
                1. - t,
            );
        } else {
            self.scratch.copy_from_slice(&self.snapshot);
            wipe::join(
                &mut self.scratch,
                &surface.pixels,
                job.grid.w,
                wipe::BLOCKS,
                t,
            );
            std::mem::swap(&mut self.scratch, &mut surface.pixels);
        }
        false
    }
}

struct Renderer {
    ctx: CanvasRenderingContext2d,
    surface: Surface,
    live: Option<Live>,
    island: Option<Live>,
    cut: Option<Cut>,
    figure_screen: Option<Screen>,
    react: f32,
}

impl Renderer {
    fn new(canvas: &HtmlCanvasElement, grid: Grid) -> Result<Self> {
        let ctx: CanvasRenderingContext2d =
            canvas.get_context("2d")?.ok_or("canvas 2d")?.dyn_into()?;
        let surface = Surface::new(canvas, &ctx, grid)?;
        Ok(Self {
            ctx,
            surface,
            live: None,
            island: None,
            cut: None,
            figure_screen: None,
            react: 0.0,
        })
    }

    // On a slow device there may be no idle callback before the first
    // press. Mesh the island under the opening poster, before exposing
    // the hotbar. Only the stage owns it, so the map demo cannot use it up.
    fn prepare_island(&mut self, job: &Job) {
        if job.stage
            && self.live.is_none()
            && self.island.is_none()
            && let Some(index) = SCENES.iter().position(|&id| id == "map")
            && job.subject != Some(Subject::Scene(index))
            && let Some(scene) = crate::scene("map")
        {
            self.island = Some(Live {
                index,
                scene,
                screen: Screen::new(),
            });
        }
    }

    fn switch(&mut self, index: usize, job: &Job) -> Result<()> {
        if self.live.as_ref().is_some_and(|live| live.index == index) {
            return Ok(());
        }
        let previous = self.live.take();
        if let Some(old) = &previous
            && !job.paused
        {
            let count = self.surface.pixels.len();
            let cut = self.cut.get_or_insert_with(|| Cut {
                reverse: false,
                start: job.now,
                snapshot: vec![0; count],
                scratch: vec![0; count],
            });
            cut.reverse = index < old.index;
            cut.start = job.now;
            cut.snapshot.copy_from_slice(&self.surface.pixels);
        }
        // A return to Maps should be as quick as a first visit. Retain the
        // stage's meshed model, including its orbit, without ticking it.
        if previous
            .as_ref()
            .is_some_and(|old| SCENES[old.index] == "map")
        {
            self.island = previous;
        }
        if SCENES[index] == "map"
            && let Some(mut map) = self.island.take()
        {
            map.scene.resize(job.grid.w, job.grid.h, job.side);
            self.live = Some(map);
            return Ok(());
        }
        let mut scene = crate::scene(SCENES[index]).ok_or("unknown scene")?;
        scene.resize(job.grid.w, job.grid.h, job.side);
        self.live = Some(Live {
            index,
            scene,
            screen: Screen::new(),
        });
        Ok(())
    }

    fn draw(&mut self, canvas: &HtmlCanvasElement, job: &mut Job) -> Result<()> {
        let Grid { w, h, .. } = job.grid;
        if (w, h) != (self.surface.frame.w(), self.surface.frame.h()) {
            self.surface = Surface::new(canvas, &self.ctx, job.grid)?;
            self.cut = None;
            // A press and resize can share one animation frame. A fresh
            // surface contains no previous pixels to use for a turn.
            if self
                .live
                .as_ref()
                .is_some_and(|live| job.subject != Some(Subject::Scene(live.index)))
            {
                self.live = None;
            } else if let Some(live) = &mut self.live {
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
            self.prepare_island(job);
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
            let frame = &mut self.surface.frame;
            frame.clear(ink::BLUE_1);
            live.scene.draw(frame, &input);
            if let Some(ms) = job.cost {
                let text = format!("{name} {:.2}  {ms:.1}MS", job.at);
                let y = if job.meter.is_some() { h / 3 } else { h - 11 };
                for (line, text) in std::iter::once(&text).chain(&job.meter).enumerate() {
                    let top = y + line as i32 * 9;
                    frame.rect(2, top, Font::Small.width(text) + 6, 9, ink::STONE_1);
                    frame.text(Font::Small, 5, top + 2, text, ink::WHITE_3);
                }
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
        if let Some(cut) = &mut self.cut
            && cut.composite(&mut self.surface, job)
        {
            self.cut = None;
        }
        self.surface.data.copy_from(&self.surface.pixels);
        self.ctx.put_image_data(&self.surface.image, 0., 0.)
    }
}
