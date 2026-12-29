//! Enhance the static guide without changing native anchor navigation.

mod finder;
mod navigation;
mod search;

use crate::page::{Result, copies, each};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Document, Element, Window};

pub(super) fn install(window: &Window, doc: &Document) -> Result<()> {
    let root = doc.document_element().ok_or("root")?;
    copies(window, doc, &root, true)?;
    finder::install(window, doc)?;
    root.set_attribute("data-reader", "on")?;

    // Avoid scrollIntoView: it can also move the article away from a deep link.
    if let Some(current) = doc.query_selector("a[aria-current=page]")? {
        let mut ancestor = current.parent_element();
        while let Some(panel) = ancestor {
            if panel == root || panel.tag_name() == "BODY" {
                break;
            }
            if panel.client_height() > 0 && panel.scroll_height() > panel.client_height() {
                reveal(&panel, &current);
                break;
            }
            ancestor = panel.parent_element();
        }
    }

    let mut links = Vec::new();
    each(&root, "nav[data-spy] a[href^='#']", |link| {
        if let Some(href) = link.get_attribute("href")
            && let Some(section) = doc.get_element_by_id(&href[1..])
        {
            links.push((link, section));
        }
        Ok(())
    })?;
    if links.is_empty() {
        return Ok(());
    }
    let mut current: Option<usize> = None;
    let mut update = move || {
        let height = root.client_height();
        let bottom = root.scroll_height() - height;
        let active = navigation::active_section(
            links
                .iter()
                .map(|(_, heading)| heading.get_bounding_client_rect().top()),
            height,
            bottom > 0 && root.scroll_top() >= bottom - 1,
        );
        if active != current {
            if let Some(i) = current {
                let _ = links[i].0.remove_attribute("aria-current");
            }
            if let Some(i) = active {
                let _ = links[i].0.set_attribute("aria-current", "true");
            }
            current = active;
        }
    };
    update();
    let handler = Closure::<dyn FnMut()>::new(update).into_js_value();
    for event in ["scroll", "resize", "pageshow", "load"] {
        window.add_event_listener_with_callback(event, handler.unchecked_ref())?;
    }
    Ok(())
}

fn reveal(panel: &Element, item: &Element) {
    let bounds = panel.get_bounding_client_rect();
    let row = item.get_bounding_client_rect();
    let above = row.top() - bounds.top();
    let below = row.bottom() - bounds.bottom();
    if above < 0. || below > 0. {
        let delta = if above < 0. {
            above.floor()
        } else {
            below.ceil()
        };
        panel.set_scroll_top(panel.scroll_top() + delta as i32);
    }
}
