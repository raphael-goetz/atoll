//! Shared viewport geometry for non-modal surfaces. Positions are in CSS
//! pixels, in the same coordinate system as client rects and pointer events.
use dioxus::prelude::*;

/// Preferred physical edge of a trigger, or viewport edge for a sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    /// Above the trigger.
    Top,
    /// To the right.
    Right,
    /// Below the trigger.
    #[default]
    Bottom,
    /// To the left.
    Left,
}

#[cfg(any(test, target_arch = "wasm32"))]
mod geometry {
    use super::Side;

    const INSET: f64 = 8.0;
    const GAP: f64 = 4.0;

    #[derive(Clone, Copy)]
    pub(super) struct Rect {
        pub x: f64,
        pub y: f64,
        pub width: f64,
        pub height: f64,
    }

    /// Keep the preferred edge when it fits. Otherwise use the larger space
    /// and shift both axes. CSS independently limits oversize panels.
    pub(super) fn place(
        side: Side,
        anchor: Rect,
        (width, height): (f64, f64),
        (vw, vh): (f64, f64),
    ) -> (f64, f64) {
        let horizontal = matches!(side, Side::Left | Side::Right);
        let (start, end, size, limit) = if horizontal {
            (anchor.x, anchor.x + anchor.width, width, vw)
        } else {
            (anchor.y, anchor.y + anchor.height, height, vh)
        };
        let before = start - GAP - INSET;
        let after = limit - end - GAP - INSET;
        let prefer_before = matches!(side, Side::Left | Side::Top);
        let use_before = if prefer_before {
            before >= size || before >= after
        } else {
            after < size && before > after
        };
        let main = if use_before {
            start - GAP - size
        } else {
            end + GAP
        };
        let (x, y) = if horizontal {
            (main, anchor.y)
        } else {
            (anchor.x, main)
        };
        let shift = |v: f64, bound: f64| v.clamp(INSET, bound.max(INSET));
        (shift(x, vw - width - INSET), shift(y, vh - height - INSET))
    }
}

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn use_window_events(
    names: &'static [&'static str],
    handler: impl FnMut(web_sys::Event) + 'static,
) {
    use wasm_bindgen::{JsCast, closure::Closure};
    let handler = use_callback(handler);
    let listener = use_hook(|| {
        let window = web_sys::window()?;
        let listener = Closure::<dyn FnMut(web_sys::Event)>::new(move |event| handler.call(event));
        for name in names {
            let _ = window.add_event_listener_with_callback_and_bool(
                name,
                listener.as_ref().unchecked_ref(),
                true,
            );
        }
        Some(std::rc::Rc::new((window, listener)))
    });
    use_drop(move || {
        if let Some(listener) = listener {
            for name in names {
                let _ = listener.0.remove_event_listener_with_callback_and_bool(
                    name,
                    listener.1.as_ref().unchecked_ref(),
                    true,
                );
            }
        }
    });
}

pub(crate) fn use_outside(_root: &str, _on_dismiss: EventHandler<()>) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let root = _root.to_owned();
        use_window_events(&["pointerdown", "focusin"], move |event| {
            if let Some(root) = element(&root)
                && let Some(target) = event
                    .target()
                    .and_then(|e| e.dyn_into::<web_sys::Node>().ok())
                && !root.contains(Some(&target))
            {
                _on_dismiss.call(());
            }
        });
    }
}

// A hover hint can be visible while focus is elsewhere. Handle Escape before
// a containing dialog sees the same key, without changing keyboard focus.
pub(crate) fn use_tooltip_escape(_on_escape: EventHandler<()>) {
    #[cfg(target_arch = "wasm32")]
    use_window_events(&["keydown"], move |event| {
        use wasm_bindgen::JsCast;
        if let Some(key) = event.dyn_ref::<web_sys::KeyboardEvent>()
            && key.key() == "Escape"
            && !key.is_composing()
            && !key.default_prevented()
        {
            key.prevent_default();
            key.stop_propagation();
            _on_escape.call(());
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn measure(anchor: &str, panel: &str, side: Side, point: Option<(f64, f64)>) -> Option<(f64, f64)> {
    use geometry::{Rect, place};
    let window = web_sys::window()?;
    let viewport = window.document()?.document_element()?;
    let panel = element(panel)?.get_bounding_client_rect();
    let anchor = if let Some((x, y)) = point {
        Rect {
            x,
            y,
            width: 0.0,
            height: 0.0,
        }
    } else {
        let rect = element(anchor)?.get_bounding_client_rect();
        Rect {
            x: rect.x(),
            y: rect.y(),
            width: rect.width(),
            height: rect.height(),
        }
    };
    Some(place(
        side,
        anchor,
        (panel.width(), panel.height()),
        (
            viewport.client_width().into(),
            viewport.client_height().into(),
        ),
    ))
}

// Dioxus applies namespaced styles through CSSOM, compatible with Studio's CSP.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
struct ParentPosition(Signal<Option<(f64, f64)>>);

#[cfg(target_arch = "wasm32")]
pub(crate) fn use_position(
    anchor: &str,
    panel: &str,
    side: Side,
    point: Option<(f64, f64)>,
) -> Vec<Attribute> {
    let mut position = use_signal(|| None);
    // A nested surface can mount before its parent has been measured. Recheck
    // the anchor after the parent has moved, even if neither changed size.
    let parent = try_use_context::<ParentPosition>();
    use_context_provider(|| ParentPosition(position));
    let anchor = anchor.to_owned();
    let panel = panel.to_owned();
    let refresh = use_callback(move |()| {
        let next = measure(&anchor, &panel, side, point);
        if *position.peek() != next {
            position.set(next);
        }
    });
    use_effect(use_reactive((&side, &point), move |_| {
        if let Some(ParentPosition(parent)) = parent {
            let _ = parent();
        }
        refresh.call(());
    }));
    use_window_events(&["resize", "scroll"], move |_| refresh.call(()));
    let mut attrs = vec![dioxus::html::onresize(move |_| refresh.call(()))];
    if let Some((x, y)) = position() {
        attrs.push(Attribute::new(
            "left",
            format!("{x}px"),
            Some("style"),
            false,
        ));
        attrs.push(Attribute::new(
            "top",
            format!("{y}px"),
            Some("style"),
            false,
        ));
    }
    attrs
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn use_position(_: &str, _: &str, _: Side, _: Option<(f64, f64)>) -> Vec<Attribute> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::{Side::*, geometry::*};

    #[test]
    fn fits_or_flips_on_each_edge_then_shifts_the_cross_axis() {
        let anchor = Rect {
            x: 25.0,
            y: 40.0,
            width: 20.0,
            height: 12.0,
        };
        let size = (24.0, 20.0);
        let viewport = (120.0, 100.0);
        assert_eq!(place(Bottom, anchor, size, viewport), (25.0, 56.0));
        assert_eq!(place(Top, anchor, size, viewport), (25.0, 16.0));
        assert_eq!(place(Left, anchor, size, viewport), (49.0, 40.0));
        assert_eq!(
            place(Top, Rect { y: 0.0, ..anchor }, size, viewport),
            (25.0, 16.0)
        );
        let corner = Rect {
            x: 112.0,
            y: 98.0,
            width: 0.0,
            height: 0.0,
        };
        assert_eq!(place(Right, corner, size, viewport), (84.0, 72.0));
        assert_eq!(place(Bottom, corner, size, viewport), (88.0, 72.0));
    }

    #[test]
    fn oversized_panels_and_off_screen_anchors_do_not_invert_clamp_bounds() {
        for side in [Top, Left, Right, Bottom] {
            let corner = Rect {
                x: -40.0,
                y: -3.0,
                width: 0.0,
                height: 0.0,
            };
            assert_eq!(place(side, corner, (90.0, 70.0), (12.0, 10.0)), (8.0, 8.0));
            assert_eq!(
                place(side, corner, (30.0, 20.0), (320.0, 400.0)),
                (8.0, 8.0)
            );
        }
    }
}
