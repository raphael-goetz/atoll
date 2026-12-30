//! Shared by the two small browser programs, independent of the renderer.

use std::{cell::Cell, rc::Rc};

use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Document, Element, Event, EventTarget, Window};

pub(super) type Result<T> = std::result::Result<T, JsValue>;

pub(super) fn each(
    root: &Element,
    selector: &str,
    mut visit: impl FnMut(Element) -> Result<()>,
) -> Result<()> {
    let list = root.query_selector_all(selector)?;
    for n in 0..list.length() {
        if let Some(node) = list.item(n) {
            visit(node.dyn_into()?)?;
        }
    }
    Ok(())
}

pub(super) fn listen(
    element: &Element,
    event: &str,
    callback: impl FnMut() -> Result<()> + 'static,
) -> Result<()> {
    let handle = Closure::<dyn FnMut() -> Result<()>>::new(callback);
    element.add_event_listener_with_callback(event, handle.into_js_value().unchecked_ref())
}

/// Listen for the life of the page. Every event reaches the callback.
pub(super) fn on(
    target: &EventTarget,
    events: &[&str],
    callback: impl FnMut(Event) -> Result<()> + 'static,
) -> Result<()> {
    let handle = Closure::<dyn FnMut(Event) -> Result<()>>::new(callback).into_js_value();
    for event in events {
        target.add_event_listener_with_callback(event, handle.unchecked_ref())?;
    }
    Ok(())
}

/// The button or link that an event belongs to, also from an icon inside it.
pub(super) fn closest(event: &Event, selector: &str) -> Result<Option<Element>> {
    match event.target().and_then(|v| v.dyn_into::<Element>().ok()) {
        Some(target) => target.closest(selector),
        None => Ok(None),
    }
}

/// An invisible line that screen readers read out whenever its text changes.
pub(super) fn status(doc: &Document) -> Result<Element> {
    let status = doc.create_element("span")?;
    status.set_class_name("ui-sr-only");
    status.set_attribute("role", "status")?;
    status.set_attribute("aria-live", "polite")?;
    status.set_attribute("aria-atomic", "true")?;
    doc.body().ok_or("body")?.append_child(&status)?;
    Ok(status)
}

fn select_command(source: &Element, status: &Element) {
    let selected = source
        .owner_document()
        .and_then(|doc| doc.get_selection().ok().flatten())
        .is_some_and(|selection| selection.select_all_children(source).is_ok());
    status.set_text_content(Some(if selected {
        "Copy blocked. Copy the selected text."
    } else {
        "Copy blocked. Select the text and copy it."
    }));
}

/// One listener serves all copy buttons, also those that arrive with another
/// docs page. Code cards remove their message after two seconds.
pub(super) fn copies(window: &Window, doc: &Document, code_card: bool) -> Result<()> {
    let (window, page) = (window.clone(), doc.clone());
    let message: Rc<Cell<Option<(i32, Element)>>> = Rc::default();
    on(doc, &["click"], move |event| {
        let Some(button) = closest(&event, "button[data-copy]")? else {
            return Ok(());
        };
        let source = button
            .get_attribute("data-copy")
            .and_then(|id| page.get_element_by_id(&id));
        let status = match button.parent_element() {
            Some(bar) => bar.query_selector("[data-copy-status]")?,
            None => None,
        };
        let (Some(source), Some(status)) = (source, status) else {
            return Ok(());
        };
        // Never offer to copy a heading from a stale or malformed code card.
        // Wait for the browser's answer before a second clipboard write.
        if (code_card && source.tag_name() != "CODE") || button.has_attribute("aria-busy") {
            return Ok(());
        }
        if let Some((timer, old)) = message.take() {
            window.clear_timeout_with_handle(timer);
            old.set_text_content(None);
        }
        status.set_text_content(None);
        let clipboard = window.navigator().clipboard();
        if clipboard.is_undefined() || clipboard.is_null() {
            select_command(&source, &status);
            return Ok(());
        }
        let text = source.text_content().unwrap_or_default();
        // Preserve indentation in code copied into an editor.
        let text = if code_card {
            text.trim_end_matches('\n')
        } else {
            text.trim()
        };
        button.set_attribute("aria-busy", "true")?;
        let (pressed, shown) = (button.clone(), status.clone());
        let (window, message) = (window.clone(), message.clone());
        let done = Closure::once(move |_: JsValue| {
            let _ = pressed.remove_attribute("aria-busy");
            if !code_card {
                shown.set_text_content(Some("Copied."));
                return;
            }
            shown.set_text_content(Some("Copied"));
            let old = shown.clone();
            let clear = Closure::once_into_js(move || old.set_text_content(None));
            if let Ok(timer) = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(clear.unchecked_ref(), 2000)
            {
                message.set(Some((timer, shown)));
            }
        });
        let blocked = Closure::once(move |_: JsValue| {
            let _ = button.remove_attribute("aria-busy");
            select_command(&source, &status);
        });
        let _ = clipboard.write_text(text).then2(&done, &blocked);
        // The browser drops both together with the answer.
        done.into_js_value();
        blocked.into_js_value();
        Ok(())
    })
}
