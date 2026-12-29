//! Native page controls that also work when motion is disabled.

use super::{Host, Result, controls::each};
use std::rc::Rc;
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Element, Event, HtmlInputElement};

fn select_command(source: &Element, status: &Element) {
    let selected = source
        .owner_document()
        .and_then(|doc| doc.get_selection().ok().flatten())
        .is_some_and(|selection| selection.select_all_children(source).is_ok());
    status.set_text_content(Some(if selected {
        "Text selected. Copy it now."
    } else {
        "Select the command and copy it."
    }));
}

pub(super) fn install(host: &Rc<Host>) -> Result<()> {
    let root = host.doc.document_element().ok_or("root")?;
    each(&root, "button[data-copy]", |button| {
        let Some(id) = button.get_attribute("data-copy") else {
            return Ok(());
        };
        let Some(source) = host.doc.get_element_by_id(&id) else {
            return Ok(());
        };
        let parent = button.parent_element().ok_or("command")?;
        let status = if let Some(status) = parent.query_selector("[data-copy-status]")? {
            status
        } else {
            let status = host.doc.create_element("span")?;
            status.set_attribute("data-copy-status", "")?;
            parent.append_child(&status)?;
            status
        };
        status.set_attribute("role", "status")?;
        status.set_attribute("aria-atomic", "true")?;
        let done = status.clone();
        let success = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            done.set_text_content(Some("Copied."));
        });
        let (command, rejected) = (source.clone(), status.clone());
        let failure = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            select_command(&command, &rejected);
        });
        let window = host.window.clone();
        host.listen(&button, "click", move |_, _| {
            let Some(text) = source.text_content() else {
                return Ok(());
            };
            status.set_text_content(None);
            let clipboard = window.navigator().clipboard();
            if clipboard.is_undefined() || clipboard.is_null() {
                select_command(&source, &status);
            } else {
                let _ = clipboard.write_text(text.trim()).then2(&success, &failure);
            }
            Ok(())
        })
    })?;
    each(&root, "button[data-step]", |button| {
        let delta = button
            .get_attribute("data-step")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(1);
        let Some(parent) = button.parent_element() else {
            return Ok(());
        };
        let Some(input) = parent.query_selector("input[type=number]")? else {
            return Ok(());
        };
        let input: HtmlInputElement = input.dyn_into()?;
        // web-sys doesn't expose stepUp. Let the input element handle its
        // own bounds and step size, then use the regular input event path.
        let step: js_sys::Function = js_sys::Reflect::get(&input, &"stepUp".into())?.dyn_into()?;
        let click = Closure::<dyn FnMut() -> Result<()>>::new(move || {
            step.call1(&input, &delta.into())?;
            input.dispatch_event(&Event::new("input")?)?;
            Ok(())
        });
        button.add_event_listener_with_callback("click", click.into_js_value().unchecked_ref())
    })?;
    each(&root, "input[data-search]", |el| {
        let input: HtmlInputElement = el.clone().dyn_into()?;
        let mut rows: Vec<(Element, String)> = Vec::new();
        each(&root, "[data-player]", |row| {
            let name = row
                .get_attribute("data-player")
                .unwrap_or_default()
                .to_lowercase();
            rows.push((row, name));
            Ok(())
        })?;
        host.listen(&el, "input", move |_, _| {
            let query = input.value().trim().to_lowercase();
            for (row, name) in &rows {
                if name.contains(&query) {
                    row.remove_attribute("hidden")?;
                } else {
                    row.set_attribute("hidden", "")?;
                }
            }
            Ok(())
        })
    })
}
