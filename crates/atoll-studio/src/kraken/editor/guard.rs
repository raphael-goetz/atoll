//! Keep the unsaved buffer in its editor. The enclosing workspace owns the
//! destination so shell links and the network picker use the same prompt.

use atoll_ui::{Button, ButtonVariant, Modal, ModalKind};
use dioxus::{prelude::*, router::RouterContext};

use crate::Route;

#[derive(Clone, Copy)]
pub(crate) struct Guard {
    router: RouterContext,
    dirty: Signal<bool>,
    target: Signal<Option<Route>>,
}

pub(crate) fn use_guard() -> Guard {
    let router = router();
    let dirty = use_signal(|| false);
    let target = use_signal(|| None);
    use_context_provider(|| Guard {
        router,
        dirty,
        target,
    })
}

impl Guard {
    pub(crate) fn dirty(self) -> bool {
        *self.dirty.peek()
    }

    pub(in crate::kraken) fn pending(self) -> bool {
        self.target.read().is_some()
    }

    pub(crate) fn open(mut self, route: Route) {
        let current = self.router.current::<Route>();
        if current == route {
            return;
        }
        if self.dirty() && !same_game(&current, &route) {
            self.target.set(Some(route));
        } else {
            self.router.push(route);
        }
    }

    pub(super) fn dismiss(mut self) {
        self.target.set(None);
    }

    pub(super) fn leave(mut self) -> bool {
        let target = self.target.write().take();
        if let Some(route) = target {
            self.dirty.set(false);
            self.router.push(route);
            return true;
        }
        false
    }
}

/// The tabs of a game share its unsaved rules.
fn same_game(from: &Route, to: &Route) -> bool {
    matches!(
        (from, to),
        (
            Route::Game { network, game_key, .. },
            Route::Game { network: other, game_key: key, .. },
        ) if network == other && game_key == key
    )
}

/// Ask before a reload, a closed tab or a shell link loses what `dirty` marks.
/// Shell links also need a [`LeavePrompt`]; a modal dialog has none to follow.
/// `kept` says that the browser already has the edits, so that closing the tab
/// loses nothing.
pub(crate) fn use_edits(dirty: bool, kept: bool) -> Guard {
    let mut guard = use_context::<Guard>();
    let mut safe = use_signal(|| false);
    use_effect(use_reactive((&kept,), move |(kept,)| safe.set(kept)));
    use_drop(move || {
        guard.dirty.set(false);
        guard.target.set(None);
    });
    use_effect(use_reactive((&dirty,), move |(dirty,)| {
        guard.dirty.set(dirty)
    }));
    #[cfg(target_arch = "wasm32")]
    {
        use std::rc::Rc;
        use web_sys::wasm_bindgen::{JsCast, closure::Closure};
        let listener = use_hook(move || {
            let handler = Closure::<dyn Fn(web_sys::Event)>::new(move |event: web_sys::Event| {
                if *guard.dirty.peek() && !*safe.peek() {
                    event.prevent_default();
                }
            });
            let window = web_sys::window()?;
            window
                .add_event_listener_with_callback("beforeunload", handler.as_ref().unchecked_ref())
                .ok()?;
            Some((window, Rc::new(handler)))
        });
        use_drop(move || {
            if let Some((window, handler)) = listener {
                let _ = window.remove_event_listener_with_callback(
                    "beforeunload",
                    handler.as_ref().as_ref().unchecked_ref(),
                );
            }
        });
    }
    guard
}

#[component]
pub(crate) fn LeavePrompt(
    pending: bool,
    can_save: bool,
    action: String,
    #[props(default)] kept: bool,
    on_save: EventHandler<()>,
    #[props(default)] on_discard: EventHandler<()>,
) -> Element {
    let guard = use_context::<Guard>();
    if guard.target.read().is_none() {
        return rsx! {};
    }
    let actions = rsx! {
        Button { label:"Discard changes", variant:ButtonVariant::Destructive,
            disabled: pending, on_press:move |_| { on_discard.call(()); guard.leave(); } }
        if kept {
            Button { id:"kr-leave", label:"Leave and keep them", disabled:pending, on_press:move |_| { guard.leave(); } }
        }
        if can_save {
            Button { label:action, variant:ButtonVariant::Primary, disabled:pending,
                on_press:move |_| on_save.call(()) }
        }
    };
    rsx! {
        Modal { id:"kr-unsaved",title:"Leave without saving?",kind:ModalKind::Confirmation,
            on_dismiss:move |_| guard.dismiss(), pending, actions,
            if pending { p { role:"status", "Waiting for your changes to save…" } }
            else if kept { p { "Your changes are not saved yet. This browser keeps them until you come back." } }
            else { p { "Leaving this page discards your unsaved edits. Cancel to keep editing." } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_tabs_of_one_game_share_their_edits() {
        let route = |path: &str| path.parse::<Route>().unwrap();
        let rules = route("/games/hill?tab=rules");
        assert!(same_game(&rules, &route("/games/hill?tab=versions")));
        assert!(!same_game(&rules, &route("/games/harbor?tab=rules")));
        assert!(!same_game(&rules, &route("/games")));
        assert!(!same_game(&route("/games"), &route("/games")));
    }
}
