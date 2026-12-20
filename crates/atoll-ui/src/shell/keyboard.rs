//! Native links stay in the tab order. Up, Down, Home and End are shortcuts
//! across just the visible destinations and group buttons in one landmark.
use dioxus::prelude::*;

pub(super) fn owns(event: &KeyboardEvent) -> bool {
    event.default_action_enabled() && !event.is_composing() && event.modifiers().is_empty()
}

pub(super) fn target(key: Key, index: Option<usize>, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    match key {
        Key::Home => Some(0),
        Key::End => Some(last),
        Key::ArrowUp => Some(index.and_then(|i| i.checked_sub(1)).unwrap_or(last)),
        Key::ArrowDown => Some(index.filter(|&i| i < last).map_or(0, |i| i + 1)),
        _ => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn travel(_: KeyboardEvent) {}

#[cfg(target_arch = "wasm32")]
pub(super) fn travel(event: KeyboardEvent) {
    use dioxus::web::WebEventExt;
    use wasm_bindgen::JsCast;

    if !owns(&event)
        || !matches!(
            event.key(),
            Key::Home | Key::End | Key::ArrowUp | Key::ArrowDown
        )
    {
        return;
    }
    if let Some(node) = event
        .try_as_web_event()
        .and_then(|e| e.target())
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        && let Some(nav) = node.closest("nav").ok().flatten()
        && move_focus(&nav, event.key())
    {
        event.prevent_default();
        event.stop_propagation();
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn move_focus(nav: &web_sys::Element, key: Key) -> bool {
    use wasm_bindgen::JsCast;
    let Ok(items) = nav.query_selector_all("button:enabled,a[href]") else {
        return false;
    };
    let visible: Vec<_> = (0..items.length())
        .filter_map(|index| items.item(index)?.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|item| item.offset_width() > 0)
        .collect();
    let from = visible
        .iter()
        .position(|item| item.matches(":focus").unwrap_or(false));
    target(key, from, visible.len()).is_some_and(|index| visible[index].focus().is_ok())
}

pub(super) fn left(_event: FocusEvent, _root: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        if let Some(root) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|doc| doc.get_element_by_id(_root))
            && let Some(next) = _event.try_as_web_event().and_then(|e| e.related_target())
            && let Some(node) = next.dyn_ref::<web_sys::Node>()
        {
            return !root.contains(Some(node));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arrows_wrap_in_the_visible_list_without_stealing_tab_or_activation() {
        assert_eq!(target(Key::ArrowDown, None, 3), Some(0));
        assert_eq!(target(Key::ArrowUp, None, 3), Some(2));
        assert_eq!(target(Key::ArrowDown, Some(2), 3), Some(0));
        assert_eq!(target(Key::ArrowUp, Some(0), 3), Some(2));
        assert_eq!(target(Key::End, Some(0), 3), Some(2));
        assert_eq!(target(Key::Home, Some(1), 3), Some(0));
        assert_eq!(target(Key::ArrowDown, None, 0), None);
        for key in [Key::Tab, Key::Enter, Key::Escape] {
            assert_eq!(target(key, Some(1), 3), None);
        }
    }
}
