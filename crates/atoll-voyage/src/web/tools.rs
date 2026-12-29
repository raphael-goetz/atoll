//! Native page controls that also work when motion is disabled.

mod sections;

use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Document, Element, Event, HtmlInputElement, Window};

type Result<T> = std::result::Result<T, JsValue>;

fn each(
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

fn listen(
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
        "Text selected. Copy it now."
    } else {
        "Select the command and copy it."
    }));
}

pub(super) fn install(window: &Window, doc: &Document) -> Result<()> {
    let root = doc.document_element().ok_or("root")?;
    each(&root, "button[data-copy]", |button| {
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
        let done = status.clone();
        let success = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            done.set_text_content(Some("Copied."));
        });
        let (command, rejected) = (source.clone(), status.clone());
        let failure = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            select_command(&command, &rejected);
        });
        let window = window.clone();
        listen(&button, "click", move || {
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
    each(&root, "button[data-step], .ui-number > button", |button| {
        let Some(parent) = button.parent_element() else {
            return Ok(());
        };
        let first = parent.query_selector(":scope > button")?;
        let delta = button
            .get_attribute("data-step")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(if first.as_ref() == Some(&button) {
                -1
            } else {
                1
            });
        let Some(input) = parent.query_selector("input[type=number]")? else {
            return Ok(());
        };
        let input: HtmlInputElement = input.dyn_into()?;
        // web-sys doesn't expose stepUp. Let the input element handle its
        // own bounds and step size, then use the regular input event path.
        let step: js_sys::Function = js_sys::Reflect::get(&input, &"stepUp".into())?.dyn_into()?;
        listen(&button, "click", move || {
            step.call1(&input, &delta.into())?;
            input.dispatch_event(&Event::new("input")?)?;
            Ok(())
        })
    })?;
    each(&root, "input[data-search]", |el| {
        let input: HtmlInputElement = el.clone().dyn_into()?;
        let mut rows: Vec<(web_sys::HtmlElement, String)> = Vec::new();
        each(&root, "[data-player]", |row| {
            let name = row
                .get_attribute("data-player")
                .unwrap_or_default()
                .to_lowercase();
            rows.push((row.dyn_into()?, name));
            Ok(())
        })?;
        let status = root.query_selector("[data-search-status]")?;
        listen(&el, "input", move || {
            let query = input.value().trim().to_lowercase();
            let mut found = 0;
            for (row, name) in &rows {
                let visible = name.contains(&query);
                found += usize::from(visible);
                row.set_hidden(!visible);
                // The row is a flex container, which otherwise overrides
                // the default display:none from the hidden attribute.
                if visible {
                    row.style().remove_property("display")?;
                } else {
                    row.style().set_property("display", "none")?;
                }
            }
            if let Some(status) = &status {
                let message = match found {
                    0 => "No matching players.".to_owned(),
                    1 => "1 player found.".to_owned(),
                    n => format!("{n} players found."),
                };
                status.set_text_content(Some(&message));
            }
            Ok(())
        })
    })?;
    demos(doc, &root)?;
    stage_keys(doc, &root)?;
    sections::install(window, &root)?;
    root.set_attribute("data-tools", "on")
}

/// Details keep their native no-script behaviour. A single persistent
/// status announces the visible outcome, including when a result closes.
fn demos(doc: &Document, root: &Element) -> Result<()> {
    if root.query_selector("details[data-demo]")?.is_none() {
        return Ok(());
    }
    let status = doc.create_element("span")?;
    status.set_class_name("ui-sr-only");
    status.set_attribute("role", "status")?;
    status.set_attribute("aria-atomic", "true")?;
    doc.body().ok_or("body")?.append_child(&status)?;
    each(root, "details[data-demo]", |details| {
        let result = details
            .query_selector(":scope > p")?
            .and_then(|p| p.text_content());
        let ring = details.query_selector(":scope > .entry")?.is_some();
        let status = status.clone();
        let control = details.clone();
        listen(&details, "toggle", move || {
            let message = match (control.has_attribute("open"), ring) {
                (true, true) => "Ring is online.",
                (false, true) => "Ring stopped.",
                (true, false) => result.as_deref().unwrap_or("Done."),
                (false, false) => "Example reset.",
            };
            status.set_text_content(Some(message));
            Ok(())
        })
    })?;
    if let Some(field) = doc.get_element_by_id("daily") {
        let input: HtmlInputElement = field.clone().dyn_into()?;
        listen(&field, "change", move || {
            status.set_text_content(Some(if input.checked() {
                "Next backup tomorrow."
            } else {
                "Schedule paused."
            }));
            Ok(())
        })?;
    }
    Ok(())
}

/// Use the actual inventory controls so the same six shortcuts work before
/// the first frame, on the running stage and in the still-only presentation.
fn stage_keys(doc: &Document, root: &Element) -> Result<()> {
    let Some(stage) = root.query_selector("[data-stage]")? else {
        return Ok(());
    };
    let buttons = root.query_selector_all("[data-show]")?;
    let radios = root.query_selector_all("[data-stage-group] input[name=picture]")?;
    let root = root.clone();
    let callback =
        Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |key: web_sys::KeyboardEvent| {
            if key.default_prevented()
                || key.repeat()
                || key.is_composing()
                || key.alt_key()
                || key.ctrl_key()
                || key.meta_key()
                || key.shift_key()
            {
                return;
            }
            let Some(target) = key.target().and_then(|v| v.dyn_into::<Element>().ok()) else {
                return;
            };
            let items = if root.has_attribute("data-world") && buttons.length() != 0 {
                &buttons
            } else {
                &radios
            };
            let count = items.length();
            let focus = (0..count).find(|&n| {
                items
                    .item(n)
                    .is_some_and(|item| item.contains(Some(&target)))
            });
            let index = match (key.key().as_str(), focus) {
                ("ArrowLeft" | "ArrowUp", Some(i)) => (i + count - 1) % count,
                ("ArrowRight" | "ArrowDown", Some(i)) => (i + 1) % count,
                ("Home", Some(_)) => 0,
                ("End", Some(_)) => count - 1,
                (digit, _) => {
                    let Ok(n @ 1..=6) = digit.parse::<u32>() else {
                        return;
                    };
                    if focus.is_none() {
                        if target
                            .closest("input,textarea,select,[contenteditable],[data-paint]")
                            .ok()
                            .flatten()
                            .is_some()
                        {
                            return;
                        }
                        let rect = stage.get_bounding_client_rect();
                        let visible =
                            rect.bottom().min(f64::from(root.client_height())) - rect.top().max(0.);
                        if rect.height() <= 0. || visible < rect.height() / 3. {
                            return;
                        }
                    }
                    n - 1
                }
            };
            if let Some(item) = items
                .item(index)
                .and_then(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
            {
                key.prevent_default();
                if focus.is_some() {
                    let _ = item.focus();
                }
                item.click();
            }
        });
    doc.add_event_listener_with_callback("keydown", callback.into_js_value().unchecked_ref())
}
