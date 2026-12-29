//! Documentation controls. This entry point never starts the scene renderer.

#[cfg(target_arch = "wasm32")]
mod page;
#[cfg(target_arch = "wasm32")]
mod reader;

fn main() {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window()
        && let Some(doc) = window.document()
        && reader::install(&window, &doc).is_err()
    {
        web_sys::console::warn_1(&"The optional guide controls could not start.".into());
    }
}
