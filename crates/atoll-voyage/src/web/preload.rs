//! Warm the largest first-pose sprites one small group per idle period.
//! No second clock, canvas or network request is needed.
use super::Host;
use crate::Scene;
use crate::art::{arena, deep, map, tern, workshop};
use atoll_tide::Strip;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::{JsCast, prelude::*};

#[derive(Default)]
pub(super) struct Preload {
    next: Cell<usize>,
    pending: Cell<bool>,
}

fn strip(strip: &Strip) {
    for frame in 0..strip.len() {
        strip.at(frame).pixels();
    }
}

thread_local! {
    // Meshing the island costs more than decoding its backdrop. Prepare
    // one untouched model. No resize, simulation or drawing happens here.
    static ISLAND: RefCell<Option<Box<dyn Scene>>> = const { RefCell::new(None) };
}

pub(super) fn take(name: &str) -> Option<Box<dyn Scene>> {
    if name == "map"
        && let Some(map) = ISLAND.take()
    {
        return Some(map);
    }
    crate::scene(name)
}

const GROUPS: &[fn()] = &[
    || ISLAND.set(crate::scene("map")),
    || {
        strip(&arena::STAND_BLUE);
        strip(&arena::STAND_RED);
    },
    || {
        strip(&workshop::ITEMS);
        strip(&workshop::TOY);
    },
    || {
        map::LAYER_GALAXY.pixels();
    },
    || {
        strip(&tern::FLY);
        strip(&tern::NEAR);
    },
    || {
        deep::LAYER_SUN.pixels();
        deep::LAYER_SAND.pixels();
    },
    || {
        for runner in [
            &arena::RUNNER0,
            &arena::RUNNER1,
            &arena::RUNNER2,
            &arena::RUNNER3,
        ] {
            strip(runner);
        }
    },
    || {
        for runner in [
            &arena::RUNNER4,
            &arena::RUNNER5,
            &arena::RUNNER6,
            &arena::RUNNER7,
        ] {
            strip(runner);
        }
    },
];

impl Host {
    fn can_warm(&self) -> bool {
        let p = self.player.borrow();
        !p.paused
            && !self.doc.hidden()
            && !self.calm.matches()
            && p.views.iter().any(|v| v.stage && v.visible() && !v.failed)
    }

    pub(super) fn idle(self: &Rc<Self>) {
        let preload = &self.preload;
        let Some(&group) = GROUPS.get(preload.next.get()) else {
            return;
        };
        if preload.pending.get() || !self.can_warm() {
            return;
        }
        let host = self.clone();
        let callback = Closure::once_into_js(move || {
            host.preload.pending.set(false);
            if host.can_warm() {
                host.preload.next.set(host.preload.next.get() + 1);
                group();
            }
        });
        // Browsers without requestIdleCallback already decode on demand.
        if self
            .window
            .request_idle_callback(callback.unchecked_ref())
            .is_ok()
        {
            preload.pending.set(true);
        } else {
            preload.next.set(GROUPS.len());
        }
    }
}
