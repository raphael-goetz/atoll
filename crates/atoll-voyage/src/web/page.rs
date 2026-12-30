//! Shared by the two small browser programs, independent of the renderer.

use std::{cell::Cell, rc::Rc};

use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Document, Element, Window};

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

pub(super) fn copies(
    window: &Window,
    doc: &Document,
    root: &Element,
    code_card: bool,
) -> Result<()> {
    each(root, "button[data-copy]", |button| {
        let Some(id) = button.get_attribute("data-copy") else {
            return Ok(());
        };
        let Some(source) = doc.get_element_by_id(&id) else {
            return Ok(());
        };
        // Never offer to copy a heading from a stale or malformed code card.
        if code_card && source.tag_name() != "CODE" {
            return Ok(());
        }
        let parent = button.parent_element().ok_or("command")?;
        let status = if let Some(status) = parent.query_selector("[data-copy-status]")? {
            status
        } else {
            let status = doc.create_element("span")?;
            status.set_attribute("data-copy-status", "")?;
            parent.append_child(&status)?;
            status
        };
        status.set_attribute("role", "status")?;
        status.set_attribute("aria-atomic", "true")?;
        let window = window.clone();
        // Keep one pair of callbacks for the life of each button. Wait for
        // the browser's answer before accepting a second clipboard write.
        let pending = Rc::new(Cell::new(false));
        let timer = Rc::new(Cell::new(None));
        let clear = status.clone();
        let clear = Closure::<dyn FnMut()>::new(move || clear.set_text_content(None));
        let (busy, done) = (pending.clone(), status.clone());
        let (clock, handle) = (window.clone(), timer.clone());
        let success = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            busy.set(false);
            if code_card {
                done.set_text_content(Some("Copied"));
                handle.set(
                    clock
                        .set_timeout_with_callback_and_timeout_and_arguments_0(
                            clear.as_ref().unchecked_ref(),
                            2000,
                        )
                        .ok(),
                );
            } else {
                done.set_text_content(Some("Copied."));
            }
        });
        let (busy, command, rejected) = (pending.clone(), source.clone(), status.clone());
        let failure = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            busy.set(false);
            select_command(&command, &rejected);
        });
        listen(&button, "click", move || {
            if pending.get() {
                return Ok(());
            }
            let Some(text) = source.text_content() else {
                return Ok(());
            };
            if let Some(id) = timer.take() {
                window.clear_timeout_with_handle(id);
            }
            status.set_text_content(None);
            let clipboard = window.navigator().clipboard();
            if clipboard.is_undefined() || clipboard.is_null() {
                select_command(&source, &status);
            } else {
                pending.set(true);
                // Preserve indentation in code copied into an editor.
                let text = if code_card {
                    text.trim_end_matches('\n')
                } else {
                    text.trim()
                };
                let _ = clipboard.write_text(text).then2(&success, &failure);
            }
            Ok(())
        })
    })
}
