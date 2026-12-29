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
        let latest = Rc::new(Cell::new(0_u32));
        listen(&button, "click", move || {
            let Some(text) = source.text_content() else {
                return Ok(());
            };
            // A second click supersedes both an outstanding write and its
            // delayed feedback. Keep indentation in multi-line code cards.
            let turn = latest.get().wrapping_add(1);
            latest.set(turn);
            status.set_text_content(None);
            let clipboard = window.navigator().clipboard();
            if clipboard.is_undefined() || clipboard.is_null() {
                select_command(&source, &status);
                return Ok(());
            }
            let write = clipboard.write_text(if code_card {
                text.trim_end_matches('\n')
            } else {
                text.trim()
            });
            let (source, status) = (source.clone(), status.clone());
            let (window, latest) = (window.clone(), latest.clone());
            js_sys::futures::spawn_local(async move {
                let copied = write.await.is_ok();
                if latest.get() != turn {
                    return;
                }
                if !copied {
                    select_command(&source, &status);
                } else if code_card {
                    status.set_text_content(Some("Copied"));
                    let clear = Closure::once_into_js(move || {
                        if latest.get() == turn {
                            status.set_text_content(None);
                        }
                    });
                    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                        clear.unchecked_ref(),
                        2000,
                    );
                } else {
                    status.set_text_content(Some("Copied."));
                }
            });
            Ok(())
        })
    })
}
