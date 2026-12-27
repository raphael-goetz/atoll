//! Secrets that are made in this browser, and the two ways a person takes one
//! out of it. Nothing here logs, stores or sends what it handles. Callers keep
//! a secret in one `Zeroizing` value and drop it with the dialog.
use zeroize::Zeroizing;

/// Fill from the browser's secure source. On `false` the buffer is unusable:
/// there is no weaker source to fall back to.
pub(super) fn random(bytes: &mut [u8]) -> bool {
    #[cfg(test)]
    if fixture::BROKEN.get() {
        return false;
    }
    getrandom::fill(bytes).is_ok()
}

/// Offer `text` as a file. The bytes travel in a `Blob` whose random address
/// is released a moment later. The link is never added to the page. `true`
/// means that the browser took the file, not that it reached a disk.
#[cfg(target_arch = "wasm32")]
pub(super) fn save(name: &str, text: &str) -> bool {
    use web_sys::wasm_bindgen::JsCast;
    struct Address(String);
    impl Drop for Address {
        fn drop(&mut self) {
            let _ = web_sys::Url::revoke_object_url(&self.0);
        }
    }
    let Some(link) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.create_element("a").ok())
        .and_then(|element| element.dyn_into::<web_sys::HtmlAnchorElement>().ok())
    else {
        return false;
    };
    let bytes = js_sys::Uint8Array::from(text.as_bytes());
    let blob = web_sys::Blob::new_with_u8_array_sequence(&js_sys::Array::of1(&bytes));
    // The blob holds its own copy.
    bytes.fill(0, 0, bytes.length());
    let Some(address) = blob
        .ok()
        .and_then(|blob| web_sys::Url::create_object_url_with_blob(&blob).ok())
        .map(Address)
    else {
        return false;
    };
    link.set_href(&address.0);
    link.set_download(name);
    link.click();
    // Some browsers read the blob only after this event. The task belongs to
    // the page, so closing the dialog cannot leave the address behind.
    wasm_bindgen_futures::spawn_local(async move {
        crate::live::wait(1_000).await;
        drop(address);
    });
    true
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn save(name: &str, text: &str) -> bool {
    taken(name, text)
}

/// Write to the clipboard. A browser allows it only on HTTPS or on this
/// computer, and may ask the person first.
#[cfg(target_arch = "wasm32")]
pub(super) async fn copy(text: Zeroizing<String>) -> bool {
    let Some(window) = web_sys::window().filter(|w| w.is_secure_context()) else {
        return false;
    };
    let clipboard = window.navigator().clipboard();
    !web_sys::wasm_bindgen::JsValue::from(clipboard.clone()).is_undefined()
        && wasm_bindgen_futures::JsFuture::from(clipboard.write_text(&text))
            .await
            .is_ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn copy(text: Zeroizing<String>) -> bool {
    taken("clipboard", &text)
}

// A native build has no browser to hand a secret to. Tests look at it here.
#[cfg(not(target_arch = "wasm32"))]
fn taken(_to: &str, _text: &str) -> bool {
    #[cfg(test)]
    fixture::TAKEN.with_borrow_mut(|taken| taken.push((_to.into(), _text.into())));
    cfg!(test)
}

#[cfg(test)]
pub(crate) mod fixture {
    use std::cell::{Cell, RefCell};

    thread_local! {
        /// Stands in for a browser without a secure random source.
        pub(crate) static BROKEN: Cell<bool> = const { Cell::new(false) };
        /// Everything that left Studio, with the file name or "clipboard".
        pub(crate) static TAKEN: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    }
}
