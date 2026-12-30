//! Enhance the static guide without changing native anchor navigation.

mod chapter;
mod exchange;
mod finder;
mod navigation;
mod outline;
mod search;

use crate::page::{Result, copies, on};
use outline::Outline;
use std::{cell::RefCell, rc::Rc};
use web_sys::{Document, Element, Window};

pub(super) fn install(window: &Window, doc: &Document) -> Result<()> {
    let root = doc.document_element().ok_or("root")?;
    copies(window, doc, true)?;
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

    let outline = Rc::new(RefCell::new(Outline::new(doc, &root)));
    outline.borrow_mut().read()?;
    exchange::install(window, doc, &root, outline.clone())?;
    on(
        window,
        &["scroll", "resize", "pageshow", "load"],
        move |_| {
            outline.borrow_mut().update();
            Ok(())
        },
    )
}

/// Bring an entry of the page list to its middle, unless it is in sight.
fn middle(entry: &Element) -> Result<()> {
    if let Some(list) = entry.closest(".doc-menu")? {
        let (row, panel) = (
            entry.get_bounding_client_rect(),
            list.get_bounding_client_rect(),
        );
        let way = navigation::middle((row.top(), row.bottom()), (panel.top(), panel.bottom()));
        list.set_scroll_top(list.scroll_top() + way.round() as i32);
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
