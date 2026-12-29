//! Native page controls that also work when motion is disabled.

use super::{Host, Result, controls::each};
use std::rc::Rc;
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Element, Event, HtmlInputElement};

pub(super) fn install(host: &Rc<Host>) -> Result<()> {
    let root = host.doc.document_element().ok_or("root")?;
    each(&root, "button[data-copy]", |button| {
        let Some(id) = button.get_attribute("data-copy") else {
            return Ok(());
        };
        let Some(source) = host.doc.get_element_by_id(&id) else {
            return Ok(());
        };
        let label = button
            .query_selector("[data-copy-label]")?
            .unwrap_or_else(|| button.clone());
        let reply = |text: &'static str| {
            let label = label.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |_| label.set_text_content(Some(text)))
        };
        let success = reply("Copied");
        let failure = reply("Select text");
        let window = host.window.clone();
        host.listen(&button, "click", move |_, _| {
            let Some(text) = source.text_content() else {
                return Ok(());
            };
            let clipboard = window.navigator().clipboard();
            if clipboard.is_undefined() || clipboard.is_null() {
                label.set_text_content(Some("Select text"));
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
