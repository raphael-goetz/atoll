//! One clock for the framed scenes and the little figures around the page.
//! Every view starts as an ordinary image and can fall back independently.

mod audio;
mod bots;
mod controls;
mod meter;
mod paint;
mod preload;
mod rule;
mod scroll;
mod view;
mod wipe;

use crate::SCENES;
use js_sys::{Array, Function};
use scroll::{Cadence, select};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};
use view::{Subject, Tick, View};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{
    Document, Event, EventTarget, IntersectionObserver, IntersectionObserverEntry,
    IntersectionObserverInit, MediaQueryList, Performance, ResizeObserver, Window,
};

type Result<T> = std::result::Result<T, JsValue>;

/// Start the optional module after the static document has been parsed.
#[wasm_bindgen(start)]
pub fn start() {
    if let Some(window) = web_sys::window()
        && let Some(doc) = window.document()
        && Host::install(window, doc).is_err()
    {
        web_sys::console::warn_1(&"The views could not start. Showing still pictures.".into());
    }
}

struct Host {
    window: Window,
    doc: Document,
    clock: Performance,
    calm: MediaQueryList,
    phone: MediaQueryList,
    player: RefCell<Player>,
    callback: OnceCell<Function>,
    observers: OnceCell<(IntersectionObserver, ResizeObserver)>,
    pending: Cell<bool>,
    preload: preload::Preload,
}

impl Host {
    fn install(window: Window, doc: Document) -> Result<()> {
        let mut player = Player::default();
        let list = doc.query_selector_all("[data-view],[data-figure]")?;
        for i in 0..list.length() {
            if let Some(node) = list.item(i)
                && let Some(view) = View::new(node.dyn_into()?)?
            {
                player.views.push(view);
            }
        }
        let host = Rc::new(Self {
            clock: window.performance().ok_or("clock")?,
            calm: window
                .match_media("(prefers-reduced-motion: reduce)")?
                .ok_or("media")?,
            phone: window.match_media("(max-width: 48rem)")?.ok_or("media")?,
            window,
            doc,
            player: RefCell::new(player),
            callback: OnceCell::new(),
            observers: OnceCell::new(),
            pending: Cell::new(false),
            preload: preload::Preload::default(),
        });
        let h = host.clone();
        let callback = Closure::<dyn FnMut(f64)>::new(move |now: f64| {
            h.pending.set(false);
            if !h.doc.hidden() && h.player.borrow_mut().frame(&h, now) {
                h.wake();
                h.idle();
            }
        });
        host.callback
            .set(callback.into_js_value().unchecked_into())
            .map_err(|_| "callback")?;
        let h = host.clone();
        host.listen(&host.doc, "visibilitychange", move |p, _| {
            p.last = None;
            if h.doc.hidden() {
                p.audio.set_visible(false);
            }
            Ok(())
        })?;
        for (target, event) in [
            (host.window.as_ref() as &EventTarget, "resize"),
            (host.window.as_ref(), "pageshow"),
            (host.phone.as_ref(), "change"),
            (host.calm.as_ref(), "change"),
        ] {
            host.listen(target, event, |p, _| {
                p.resize();
                Ok(())
            })?;
        }
        controls::install(&host)?;
        host.observe()?;
        host.wake();
        Ok(())
    }

    fn observe(self: &Rc<Self>) -> Result<()> {
        let h = self.clone();
        let change = Closure::<dyn FnMut(Array)>::new(move |entries: Array| {
            let mut p = h.player.borrow_mut();
            for entry in entries
                .iter()
                .filter_map(|e| e.dyn_into::<IntersectionObserverEntry>().ok())
            {
                let target = entry.target();
                if let Some(v) = p
                    .views
                    .iter_mut()
                    .find(|v| v.element.is_same_node(Some(&target)))
                {
                    v.ratio = entry.intersection_ratio();
                    if !v.visible() {
                        v.pointer = Default::default();
                    }
                }
            }
            h.wake();
        });
        let options = IntersectionObserverInit::new();
        let levels = Array::new();
        for n in [0.0, 1.0 / 3.0, 0.5, 0.75, 1.0] {
            levels.push(&JsValue::from_f64(n));
        }
        options.set_threshold(&levels);
        let visible = IntersectionObserver::new_with_options(
            change.into_js_value().unchecked_ref(),
            &options,
        )?;
        let h = self.clone();
        let resized = Closure::<dyn FnMut()>::new(move || {
            h.player.borrow_mut().resize();
            h.wake();
        });
        let size = ResizeObserver::new(resized.into_js_value().unchecked_ref())?;
        for view in &self.player.borrow().views {
            visible.observe(&view.element);
            size.observe(&view.element);
        }
        self.observers
            .set((visible, size))
            .map_err(|_| "observers")?;
        Ok(())
    }

    fn listen(
        self: &Rc<Self>,
        target: &EventTarget,
        event: &str,
        mut action: impl FnMut(&mut Player, Event) -> Result<()> + 'static,
    ) -> Result<()> {
        let h = self.clone();
        let closure = Closure::<dyn FnMut(Event)>::new(move |event| {
            if let Ok(mut p) = h.player.try_borrow_mut()
                && action(&mut p, event).is_err()
            {
                web_sys::console::warn_1(&"This control is unavailable.".into());
            }
            h.wake();
        });
        target.add_event_listener_with_callback(event, closure.into_js_value().unchecked_ref())
    }

    fn wake(&self) {
        if !self.doc.hidden()
            && !self.pending.replace(true)
            && let Some(callback) = self.callback.get()
            && self.window.request_animation_frame(callback).is_err()
        {
            self.pending.set(false);
        }
    }
}

#[derive(Default)]
struct Player {
    views: Vec<View>,
    controls: controls::Controls,
    audio: audio::Audio,
    current: Option<usize>,
    world: bool,
    paused: bool,
    last: Option<f64>,
    cadence: Cadence,
    cost: f64,
}

impl Player {
    fn resize(&mut self) {
        self.last = None;
        for v in &mut self.views {
            v.resize = true;
        }
    }

    fn frame(&mut self, host: &Host, now: f64) -> bool {
        if host.calm.matches() {
            if self.world {
                for v in &mut self.views {
                    let _ = v.still();
                }
                if let Some(root) = host.doc.document_element() {
                    let _ = root.remove_attribute("data-world");
                }
                self.world = false;
                self.audio.set_visible(false);
            }
            self.last = None;
            return false;
        }
        let chosen = select(
            self.views
                .iter()
                .enumerate()
                .filter(|(_, v)| !v.failed)
                .filter_map(|(i, v)| {
                    // On a phone the game controls and the canvas can be a
                    // screen apart. An explicit edit gets one silent step,
                    // never a running match below the fold.
                    let edit = !v.stage
                        && (!v.commands.is_empty()
                            || v.subject.name() == "arena"
                                && self.controls.trial.pending()
                                && (self.paused || !v.visible()));
                    let ratio = scroll::participation(v.ratio, self.paused, v.needs_frame(), edit)?;
                    Some((i, ratio, v.priority()))
                }),
        );
        if chosen[0].is_none() {
            self.audio.set_visible(false);
            self.last = None;
            return false;
        }
        if !self.paused
            && self.last.is_some()
            && !self.cadence.due(now)
            && !chosen
                .into_iter()
                .flatten()
                .any(|i| self.views[i].needs_frame())
        {
            return true;
        }
        let start = host.clock.now();
        let delta = self
            .last
            .replace(now)
            .map_or(0.0, |t| ((now - t) / 1000.0).clamp(0.0, 0.05));
        let tick = Tick {
            now,
            dt: if self.paused { 0.0 } else { delta as f32 },
            paused: self.paused,
            phone: host.phone.matches(),
            debug: self.controls.debug,
            cost: self.cost,
            window: &host.window,
            height: host
                .window
                .inner_height()
                .ok()
                .and_then(|h| h.as_f64())
                .unwrap_or(1.0),
        };
        let visible = chosen
            .into_iter()
            .flatten()
            .any(|i| self.views[i].visible());
        self.audio.set_visible(visible && !self.paused);
        let mut dominant = None;
        for i in chosen.into_iter().flatten() {
            let v = &mut self.views[i];
            match v.draw(&tick) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => {
                    v.failed = true;
                    let _ = v.still();
                    web_sys::console::warn_1(
                        &format!("{} stopped. Showing its still picture.", v.subject.name()).into(),
                    );
                    continue;
                }
            }
            if self.controls.debug && v.stage && !self.paused {
                v.meter.presented(host.clock.now(), v.subject.name());
            }
            if !self.world
                && let Some(root) = host.doc.document_element()
            {
                self.world = root.set_attribute("data-world", "on").is_ok();
            }
            if let Subject::Scene(index) = v.subject
                && let Some(out) = v.output()
            {
                if v.visible() && dominant.is_none() {
                    dominant = Some(index);
                    if dominant != self.current {
                        self.current = dominant;
                        self.audio.scene(SCENES[index]);
                    }
                }
                if v.visible() && !self.paused {
                    for &sound in &out.sounds {
                        self.audio.play(sound);
                    }
                }
                // The stage presents a separate preview. Its background
                // scores must not overwrite the actual demo's results.
                if !v.stage && self.controls.deliver(v, index, &out).is_err() {
                    web_sys::console::warn_1(&"A caption could not be updated.".into());
                }
            }
        }
        self.cost = host.clock.now() - start;
        if visible && !self.paused {
            self.cadence.record(self.cost);
            true
        } else {
            self.last = None;
            false
        }
    }

    fn say(&mut self, scene: usize, key: &str, value: i32) {
        if SCENES[scene] == "arena" {
            self.controls.rule_change(scene, key, value);
        }
        for view in &mut self.views {
            if view.subject == Subject::Scene(scene) && view.commands.len() < 128 {
                view.commands.push((key.to_owned(), value));
            }
        }
    }
}
