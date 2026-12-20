//! Optional browser capabilities that are outside the enabled web-sys bindings.

use std::{cell::Cell, rc::Rc};

use dioxus::prelude::*;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};
use web_sys::{
    EventTarget,
    js_sys::{Function, Promise, Reflect},
};

pub(crate) fn method(target: &JsValue, name: &str) -> Option<Function> {
    Reflect::get(target, &name.into()).ok()?.dyn_into().ok()
}

fn preference() -> Option<EventTarget> {
    let win = web_sys::window()?;
    method(&win, "matchMedia")?
        .call1(&win, &"(prefers-reduced-motion: no-preference)".into())
        .ok()?
        .dyn_into()
        .ok()
}

fn allows_motion(query: &EventTarget) -> bool {
    Reflect::get(query, &"matches".into())
        .ok()
        .and_then(|v| v.as_bool())
        == Some(true)
}

pub(super) fn motion_allowed() -> bool {
    preference().as_ref().is_some_and(allows_motion)
}

pub(super) fn can_observe() -> bool {
    motion_allowed()
        && web_sys::window().is_some_and(|win| method(&win, "IntersectionObserver").is_some())
}

/// Keep autoplay in sync with OS changes, including while a clip is playing.
pub(crate) fn use_reduced_motion() -> ReadSignal<bool> {
    let query = use_hook(preference);
    let mut reduced = use_signal(|| !query.as_ref().is_some_and(allows_motion));
    let change = use_callback(move |value| reduced.set(value));
    let subscription = use_hook(move || {
        let query = query?;
        let source = query.clone();
        let listener = Closure::<dyn FnMut()>::new(move || change.call(!allows_motion(&source)));
        query
            .add_event_listener_with_callback("change", listener.as_ref().unchecked_ref())
            .ok()?;
        Some(Rc::new((query, listener)))
    });
    use_drop(move || {
        if let Some(subscription) = subscription {
            let (query, listener) = &*subscription;
            let _ = query
                .remove_event_listener_with_callback("change", listener.as_ref().unchecked_ref());
        }
    });
    reduced.into()
}

pub(super) fn transition(update: impl FnOnce() + 'static) {
    let Some(document) = web_sys::window().and_then(|win| win.document()) else {
        return update();
    };
    let Some(start) = method(&document, "startViewTransition").filter(|_| motion_allowed()) else {
        return update();
    };

    // Retain ownership until the browser accepts the callback. A synchronous
    // exception must neither lose the update nor run it a second time.
    let pending = Rc::new(Cell::new(Some(update)));
    let change = pending.clone();
    let scope = dioxus::core::Runtime::try_current()
        .and_then(|runtime| Some((runtime.try_current_scope_id()?, runtime)));
    let callback = Closure::once(move || {
        if let Some(update) = change.take() {
            if let Some((id, runtime)) = scope {
                runtime.in_scope(id, update);
            } else {
                update();
            }
        }
        // Give the Dioxus render queue a turn before the new snapshot.
        future_to_promise(async {
            gloo_timers::future::TimeoutFuture::new(0).await;
            Ok(JsValue::UNDEFINED)
        })
    });
    match start.call1(&document, callback.as_ref()) {
        Ok(transition) => {
            let _ = callback.into_js_value();
            // The browser can skip the animation (e.g. when superseded).
            // Its ready promise then rejects even though the update ran.
            if let Ok(ready) = Reflect::get(&transition, &"ready".into())
                && let Ok(promise) = ready.dyn_into::<Promise>()
            {
                spawn_local(async move {
                    let _ = JsFuture::from(promise).await;
                });
            }
        }
        Err(_) => {
            if let Some(update) = pending.take() {
                update();
            }
        }
    }
}
