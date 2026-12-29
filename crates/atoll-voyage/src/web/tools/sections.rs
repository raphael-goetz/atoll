//! Navigation and one-shot entrances also work on the still-only page.
use super::{Result, each};
use js_sys::Array;
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Element, IntersectionObserver, IntersectionObserverEntry, Window};

pub(super) fn install(window: &Window, root: &Element) -> Result<()> {
    navigation(window, root)?;
    let calm = window.match_media("(prefers-reduced-motion: reduce)")?;
    let clock = window.clone();
    let on_view = Closure::<dyn FnMut(Array, IntersectionObserver)>::new(
        move |entries: Array, observer: IntersectionObserver| {
            for entry in entries
                .iter()
                .filter_map(|e| e.dyn_into::<IntersectionObserverEntry>().ok())
            {
                if !entry.is_intersecting() {
                    continue;
                }
                let el = entry.target();
                observer.unobserve(&el);
                if el.get_attribute("data-reveal").as_deref() != Some("waiting")
                    || calm.as_ref().is_some_and(|media| media.matches())
                {
                    let _ = el.set_attribute("data-reveal", "shown");
                    continue;
                }
                let _ = el.set_attribute("data-reveal", "enter");
                let done = Closure::once_into_js(move || {
                    let _ = el.set_attribute("data-reveal", "shown");
                });
                let _ = clock.set_timeout_with_callback_and_timeout_and_arguments_0(
                    done.unchecked_ref(),
                    600,
                );
            }
        },
    );
    let observer = IntersectionObserver::new(on_view.into_js_value().unchecked_ref())?;
    let height = f64::from(root.client_height());
    each(root, ".ui-reveal[data-reveal=ready]", |el| {
        // Never hide anything that has already been painted above the fold.
        if el.get_bounding_client_rect().top() < height {
            el.set_attribute("data-reveal", "shown")?;
        } else {
            observer.observe(&el);
            el.set_attribute("data-reveal", "waiting")?;
            let shown = el.clone();
            super::listen(&el, "focusin", move || {
                shown.set_attribute("data-reveal", "shown")
            })?;
        }
        Ok(())
    })
}

fn navigation(window: &Window, root: &Element) -> Result<()> {
    let doc = root.owner_document().ok_or("document")?;
    let mut links = Vec::new();
    each(root, "nav.links a[href^='#']", |link| {
        if let Some(href) = link.get_attribute("href")
            && let Some(section) = doc.get_element_by_id(href.trim_start_matches('#'))
        {
            links.push((link, section));
        }
        Ok(())
    })?;
    if links.is_empty() {
        return Ok(());
    }
    let root = root.clone();
    let mut current: Option<usize> = None;
    let mut update = move || {
        let line = (f64::from(root.client_height()) * 0.35).max(80.);
        let active = links.iter().position(|(_, section)| {
            let rect = section.get_bounding_client_rect();
            rect.top() <= line && rect.bottom() > line
        });
        if active != current {
            if let Some(i) = current {
                let _ = links[i].0.remove_attribute("aria-current");
            }
            if let Some(i) = active {
                let _ = links[i].0.set_attribute("aria-current", "location");
            }
            current = active;
        }
    };
    update();
    let handler = Closure::<dyn FnMut()>::new(update).into_js_value();
    for event in ["scroll", "resize", "pageshow"] {
        window.add_event_listener_with_callback(event, handler.unchecked_ref())?;
    }
    Ok(())
}
