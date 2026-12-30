//! Small, art-free entry point. Copy and player search are independent of
//! renderer support. The large module is never requested in reduced motion.

#[cfg(target_arch = "wasm32")]
mod page;
#[cfg(target_arch = "wasm32")]
mod tools;

fn main() {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window()
        && let Some(doc) = window.document()
    {
        if tools::install(&window, &doc).is_err() {
            web_sys::console::warn_1(&"The optional page controls could not start.".into());
        }
        if renderer(&window, &doc).is_err() {
            web_sys::console::warn_1(&"Motion is unavailable. Showing still pictures.".into());
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn renderer(
    window: &web_sys::Window,
    doc: &web_sys::Document,
) -> Result<(), wasm_bindgen::JsValue> {
    use wasm_bindgen::{JsCast, prelude::*};
    let preference = window
        .match_media("(prefers-reduced-motion: reduce)")?
        .ok_or("media")?;
    let loader = doc
        .query_selector("script[data-renderer]")?
        .ok_or("module")?;
    let script = doc.create_element("script")?;
    script.set_attribute("type", "module")?;
    script.set_attribute(
        "integrity",
        &loader.get_attribute("data-integrity").ok_or("integrity")?,
    )?;
    script.set_attribute(
        "src",
        &loader.get_attribute("data-renderer").ok_or("source")?,
    )?;
    let parent = loader.parent_element().ok_or("body")?;
    if !preference.matches() {
        parent.append_child(&script)?;
        return Ok(());
    }

    // The first change away from reduce loads the renderer. From then on
    // it keeps the same views and handles preference changes itself.
    let media = preference.clone();
    let wake = Closure::<dyn FnMut()>::new(move || {
        if !media.matches() && !script.is_connected() {
            let _ = parent.append_child(&script);
        }
    });
    preference.add_event_listener_with_callback("change", wake.into_js_value().unchecked_ref())
}
