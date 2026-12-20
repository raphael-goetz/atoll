//! Native modal dialogs provide top-layer stacking and inert background content.
//! Wrap Tab explicitly at the edges, including when a heading has initial focus.

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Debug, PartialEq, Eq)]
enum Tab {
    Native,
    Stay,
    Focus(usize),
}

#[cfg(any(test, target_arch = "wasm32"))]
fn tab_target(current: Option<usize>, count: usize, backwards: bool) -> Tab {
    if count == 0 {
        Tab::Stay
    } else if backwards && current.is_none_or(|i| i == 0) {
        Tab::Focus(count - 1)
    } else if !backwards && current.is_none_or(|i| i == count - 1) {
        Tab::Focus(0)
    } else {
        Tab::Native
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) use browser::*;

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{Tab, tab_target};
    use dioxus::prelude::*;
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::JsCast;
    use web_sys::{HtmlDialogElement, HtmlElement};

    fn document() -> Option<web_sys::Document> {
        web_sys::window()?.document()
    }

    fn active() -> Option<HtmlElement> {
        document()?.active_element()?.dyn_into().ok()
    }

    fn visible(element: &HtmlElement) -> bool {
        element.offset_width() > 0
            && element.offset_height() > 0
            && element.closest("[inert],[hidden]").ok().flatten().is_none()
    }

    fn targets(panel: &web_sys::Element, selector: &str) -> Vec<HtmlElement> {
        let Ok(nodes) = panel.query_selector_all(selector) else {
            return Vec::new();
        };
        (0..nodes.length())
            .filter_map(|i| nodes.get(i)?.dyn_into::<HtmlElement>().ok())
            .filter(visible)
            .collect()
    }

    pub(in crate::overlay) fn use_panel(id: &str, docked: bool, initial: &'static str) {
        let element = use_hook(|| Rc::new(RefCell::new(None::<HtmlDialogElement>)));
        let invoker = use_hook(|| Rc::new(RefCell::new(active())));
        let mounted = element.clone();
        let origin = invoker.clone();
        let id = id.to_owned();
        use_effect(use_reactive((&docked,), move |(docked,)| {
            let Some(panel) = document()
                .and_then(|d| d.get_element_by_id(&id))
                .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
            else {
                return;
            };
            let within = active().filter(|e| panel.contains(Some(e)));
            if !docked && within.is_none() {
                origin.replace(active());
            }
            if panel.open() {
                panel.close();
            }
            if docked {
                panel.set_open(true);
            } else if panel.show_modal().is_err() {
                // A disconnected panel must never expose an unguarded confirmation.
                return;
            }
            mounted.replace(Some(panel.clone()));
            let target = within.or_else(|| {
                if docked {
                    return None;
                }
                targets(&panel, initial)
                    .into_iter()
                    .next()
                    .or_else(|| targets(&panel, "h2").into_iter().next())
            });
            if let Some(target) = target {
                let _ = target.focus();
            }
        }));
        use_drop(move || {
            if let Some(panel) = element.take() {
                let restore = panel.matches(":modal").unwrap_or(false)
                    || active().is_some_and(|e| panel.contains(Some(&e)));
                panel.close();
                if restore && let Some(origin) = invoker.take().filter(|e| e.is_connected()) {
                    let _ = origin.focus();
                }
            }
        });
    }

    pub(in crate::overlay) fn cycle(id: &str, event: &KeyboardEvent) {
        let Some(panel) = document().and_then(|d| d.get_element_by_id(id)) else {
            return;
        };
        let mut stops = targets(
            &panel,
            "button:enabled,input:enabled:not([type=hidden]),textarea:enabled,select:enabled,a[href],summary,[tabindex],[contenteditable=true]",
        );
        stops.retain(|e| e.tab_index() >= 0 && !e.matches(":disabled").unwrap_or(false));
        let backwards = event.modifiers().contains(Modifiers::SHIFT);
        let current = active().and_then(|e| stops.iter().position(|stop| stop == &e));
        match tab_target(current, stops.len(), backwards) {
            Tab::Native => {}
            Tab::Stay => event.prevent_default(),
            Tab::Focus(index) => {
                event.prevent_default();
                let _ = stops[index].focus();
            }
        }
    }

    // A native backdrop targets the dialog itself. Check both the target and
    // coordinates so padding and floating children never count as outside.
    pub(in crate::overlay) fn backdrop(
        target: Option<web_sys::EventTarget>,
        id: &str,
        x: f64,
        y: f64,
    ) -> bool {
        let Some(panel) = target.and_then(|t| t.dyn_into::<HtmlDialogElement>().ok()) else {
            return false;
        };
        let bounds = panel.get_bounding_client_rect();
        panel.id() == id
            && (x < bounds.left()
                || x >= bounds.right()
                || y < bounds.top()
                || y >= bounds.bottom())
    }
}

pub(super) fn pointer_outside(_id: &str, _event: &dioxus::prelude::PointerEvent) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        _event.try_as_web_event().is_some_and(|e| {
            e.button() == 0 && backdrop(e.target(), _id, e.client_x().into(), e.client_y().into())
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    false
}

pub(super) fn click_outside(_id: &str, _event: &dioxus::prelude::MouseEvent) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        _event
            .try_as_web_event()
            .is_some_and(|e| backdrop(e.target(), _id, e.client_x().into(), e.client_y().into()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_from_a_heading_and_wrap_in_both_directions() {
        for current in [Some(0), None] {
            assert_eq!(tab_target(current, 3, true), Tab::Focus(2));
        }
        for current in [Some(2), None] {
            assert_eq!(tab_target(current, 3, false), Tab::Focus(0));
        }
        for backwards in [true, false] {
            assert_eq!(tab_target(Some(1), 3, backwards), Tab::Native);
            assert_eq!(tab_target(Some(0), 1, backwards), Tab::Focus(0));
            assert_eq!(tab_target(None, 0, backwards), Tab::Stay);
        }
    }
}
