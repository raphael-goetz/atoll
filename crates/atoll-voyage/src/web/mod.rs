//! Browser entry point. The page and all of its still pictures stand alone.

mod controls;
mod paint;
mod scroll;
mod wipe;

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use crate::SCENES;
use js_sys::Function;
use paint::Canvas;
use scroll::{Cadence, Section, Spring, View};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{
    Document, Element, Event, EventTarget, IntersectionObserver, IntersectionObserverEntry,
    MediaQueryList, Performance, Window,
};

type Result<T> = std::result::Result<T, JsValue>;

// The sound implementation lands independently of the browser and the scenes.
mod audio {
    #[derive(Default)]
    pub(super) struct Audio;
    impl Audio {
        pub(super) fn set_enabled(&mut self, _: bool) -> bool {
            false
        }
        pub(super) fn set_visible(&mut self, _: bool) {}
        pub(super) fn scene(&mut self, _: &str) {}
        pub(super) fn play(&mut self, _: crate::Sound) {}
    }
}

/// Start the decorative layer after the deferred module has loaded.
#[wasm_bindgen(start)]
pub fn start() {
    if let Some(window) = web_sys::window()
        && let Some(doc) = window.document()
        && doc.get_element_by_id("world").is_some()
        && Host::install(window, doc.clone()).is_err()
    {
        fallback(&doc);
    }
}

fn fallback(doc: &Document) {
    if let Some(root) = doc.document_element() {
        let _ = root.remove_attribute("data-world");
    }
    web_sys::console::warn_1(&"The voyage stopped. Showing still pictures.".into());
}

struct Host {
    window: Window,
    doc: Document,
    clock: Performance,
    calm: MediaQueryList,
    player: RefCell<Player>,
    callback: OnceCell<Function>,
    observer: OnceCell<IntersectionObserver>,
    pending: Cell<bool>,
    failed: Cell<bool>,
    visible: Cell<bool>,
}

impl Host {
    fn install(window: Window, doc: Document) -> Result<()> {
        let canvas = Canvas::new(&doc, &window)?;
        let host = Rc::new(Self {
            clock: window.performance().ok_or("clock")?,
            calm: window
                .match_media("(prefers-reduced-motion: reduce)")?
                .ok_or("media")?,
            window,
            doc,
            player: RefCell::new(Player::new(canvas)),
            callback: OnceCell::new(),
            observer: OnceCell::new(),
            pending: Cell::new(false),
            failed: Cell::new(false),
            visible: Cell::new(true),
        });
        // A wasm32 abort is a JS exception. Cross a catchable JS call boundary
        // before entering any scene code, including constructors and resize.
        let h = host.clone();
        let draw = Closure::<dyn FnMut(f64) -> Result<bool>>::new(move |now| {
            h.player.borrow_mut().frame(&h, now)
        })
        .into_js_value()
        .unchecked_into::<Function>();
        let h = host.clone();
        let callback = Closure::<dyn FnMut(f64)>::new(move |now: f64| {
            h.pending.set(false);
            if !h.awake() {
                return;
            }
            match draw.call1(&JsValue::UNDEFINED, &now.into()) {
                Ok(more) if more.is_truthy() => h.wake(),
                Ok(_) => {}
                Err(_) => h.fail(),
            }
        });
        host.callback
            .set(callback.into_js_value().unchecked_into())
            .map_err(|_| "callback")?;
        host.listen(&host.window, "resize", |p, _| {
            p.resize = true;
            Ok(())
        })?;
        host.listen(&host.window, "scroll", |_, _| Ok(()))?;
        host.listen(&host.window, "pageshow", |p, _| {
            p.resize = true;
            Ok(())
        })?;
        host.listen(&host.calm, "change", |p, _| {
            p.resize = true;
            Ok(())
        })?;
        let h = host.clone();
        host.listen(&host.doc, "visibilitychange", move |p, _| {
            p.last = None;
            p.audio.set_visible(h.awake());
            Ok(())
        })?;
        controls::install(&host)?;
        let h = host.clone();
        let change = Closure::<dyn FnMut(js_sys::Array)>::new(move |entries: js_sys::Array| {
            if let Ok(entry) = entries.get(0).dyn_into::<IntersectionObserverEntry>() {
                h.visible.set(entry.is_intersecting());
                if let Ok(mut p) = h.player.try_borrow_mut() {
                    p.last = None;
                    p.audio.set_visible(h.awake());
                }
                h.wake();
            }
        });
        let observer = IntersectionObserver::new(change.into_js_value().unchecked_ref())?;
        observer.observe(&host.player.borrow().canvas.node);
        host.observer.set(observer).map_err(|_| "observer")?;
        host.wake();
        Ok(())
    }

    fn listen(
        self: &Rc<Self>,
        target: &EventTarget,
        kind: &str,
        mut handle: impl FnMut(&mut Player, Event) -> Result<()> + 'static,
    ) -> Result<()> {
        let h = self.clone();
        let f = Closure::<dyn FnMut(Event)>::new(move |event| {
            if h.failed.get() {
                return;
            }
            if let Ok(mut p) = h.player.try_borrow_mut()
                && handle(&mut p, event).is_err()
            {
                h.fail();
                return;
            }
            h.wake();
        });
        target.add_event_listener_with_callback(kind, f.into_js_value().unchecked_ref())
    }

    fn awake(&self) -> bool {
        !self.failed.get() && !self.doc.hidden() && (self.visible.get() || self.calm.matches())
    }

    fn wake(&self) {
        if self.awake()
            && !self.pending.replace(true)
            && let Some(callback) = self.callback.get()
            && self.window.request_animation_frame(callback).is_err()
        {
            self.fail();
        }
    }

    fn fail(&self) {
        if !self.failed.replace(true) {
            fallback(&self.doc);
            if let Ok(mut p) = self.player.try_borrow_mut() {
                p.audio.set_visible(false);
            }
        }
    }
}

struct Player {
    canvas: Canvas,
    audio: audio::Audio,
    controls: controls::Controls,
    sections: [Section; 9],
    current: Option<usize>,
    resize: bool,
    paused: bool,
    spring: Spring,
    cadence: Cadence,
    last: Option<f64>,
    elapsed: f64,
    cost: f64,
}

impl Player {
    fn new(canvas: Canvas) -> Self {
        Self {
            canvas,
            audio: audio::Audio::default(),
            controls: controls::Controls::default(),
            sections: [Section::default(); 9],
            current: None,
            resize: true,
            paused: false,
            spring: Spring::default(),
            cadence: Cadence::default(),
            last: None,
            elapsed: 0.0,
            cost: 0.0,
        }
    }

    fn frame(&mut self, host: &Host, now: f64) -> Result<bool> {
        let calm = host.calm.matches();
        let animate = !calm && !self.paused;
        if animate && !self.resize && !self.cadence.due(now) {
            return Ok(true);
        }
        let start = host.clock.now();
        let delta = self
            .last
            .replace(now)
            .map_or(0.0, |t| ((now - t) / 1000.0).max(0.0));
        let dt = if animate { delta.min(0.05) as f32 } else { 0.0 };
        self.elapsed += f64::from(dt);
        let y = host.window.scroll_y()?;
        let resize = std::mem::take(&mut self.resize);
        if resize {
            self.canvas.layout(host, &mut self.sections, y)?;
            self.controls.layout(&host.doc, self.canvas.grid)?;
        }
        let position = self
            .spring
            .follow(y, delta, self.canvas.height, resize || !animate);
        let view = View::locate(&self.sections, position);
        let active = view.active();
        if self.current != Some(active) {
            host.doc
                .body()
                .ok_or("body")?
                .set_attribute("data-now", SCENES[active])?;
            self.current = Some(active);
            self.audio.scene(SCENES[active]);
            self.controls.release();
        }
        if calm {
            self.canvas.hide(&host.doc)?;
            return Ok(false);
        }
        self.controls.focus_area(view)?;
        if !self.canvas.open(&host.doc, view, self.paused)? {
            return Ok(true);
        }
        self.canvas
            .render(view, dt, self.cost, &mut self.controls, &mut self.audio)?;
        self.canvas.reveal(&host.doc)?;
        self.cost = host.clock.now() - start;
        self.cadence.record(self.cost);
        Ok(animate || self.spring.moving())
    }
}

fn element(doc: &Document, id: &str) -> Result<Element> {
    doc.get_element_by_id(id)
        .ok_or_else(|| JsValue::from_str(id))
}
