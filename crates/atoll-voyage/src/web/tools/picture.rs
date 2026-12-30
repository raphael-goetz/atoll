//! A picture opens large on the page. Without this program, and for a new tab,
//! its link leads to the file.

use super::super::page::{Result, closest, each, on};
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, Event, HtmlDialogElement, MouseEvent};

pub(super) fn install(doc: &Document, root: &Element) -> Result<()> {
    each(root, "a[data-opens]", |link| {
        let Some(dialog) = link
            .get_attribute("data-opens")
            .and_then(|id| doc.get_element_by_id(&id))
        else {
            return Ok(());
        };
        let dialog: HtmlDialogElement = dialog.dyn_into()?;
        let large = dialog.clone();
        on(&link, &["click"], move |event| {
            if plain(&event) {
                // A browser without dialogs fails here and follows the link.
                large.show_modal()?;
                event.prevent_default();
            }
            Ok(())
        })?;
        // Escape works by itself. Moving the picture with the mouse can end
        // beside the dialog, so a press has to begin there as well.
        let shown = dialog.clone();
        let mut began = false;
        on(&dialog, &["pointerdown", "click"], move |event| {
            let beside = beside(&shown, &event);
            if event.type_() == "pointerdown" {
                began = beside;
            } else if began && beside || closest(&event, "button")?.is_some() {
                shown.close();
            }
            Ok(())
        })
    })
}

fn plain(event: &Event) -> bool {
    let mouse: &MouseEvent = event.unchecked_ref();
    let modified = mouse.ctrl_key() || mouse.meta_key() || mouse.shift_key() || mouse.alt_key();
    mouse.button() == 0 && !modified && !event.default_prevented()
}

/// The area around an open dialog belongs to it, so ask for the place.
fn beside(dialog: &Element, event: &Event) -> bool {
    let mouse: &MouseEvent = event.unchecked_ref();
    let (x, y) = (f64::from(mouse.client_x()), f64::from(mouse.client_y()));
    let frame = dialog.get_bounding_client_rect();
    let inside =
        (frame.left()..=frame.right()).contains(&x) && (frame.top()..=frame.bottom()).contains(&y);
    !inside
        && event
            .target()
            .is_some_and(|target| dialog.is_same_node(target.dyn_ref()))
}
