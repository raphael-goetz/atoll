//! Secrets that are made in this browser, the two ways a person takes one out
//! of it, and the file that brings one back for a check. Nothing here logs, stores or sends what it handles. Callers keep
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
/// is released a minute later. The link is never added to the page. `true`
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
    // Some browsers read the blob only after this event, or after the person
    // allowed the download. The task belongs to the page, so closing the
    // dialog cannot leave the address behind.
    wasm_bindgen_futures::spawn_local(async move {
        crate::live::wait(60_000).await;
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
    if !fixture::REFUSED.get() {
        fixture::TAKEN.with_borrow_mut(|taken| taken.push((_to.into(), _text.into())));
        return true;
    }
    false
}

/// Read a small file that the person chose, without its ever leaving this
/// browser. The browser's own copy cannot be wiped, ours is.
pub(super) async fn read(file: dioxus::html::FileData) -> Option<Zeroizing<Vec<u8>>> {
    // A recovery key is one short line. Don't load a film to say so.
    if file.size() > 4096 {
        return Some(Zeroizing::new(Vec::new()));
    }
    let bytes = file.read_bytes().await.ok()?;
    Some(Zeroizing::new(Vec::from(bytes)))
}

/// The address that this Studio was opened at.
pub(super) fn address() -> String {
    #[cfg(target_arch = "wasm32")]
    if let Some(origin) = web_sys::window().and_then(|w| w.location().origin().ok()) {
        return origin;
    }
    "http://127.0.0.1:8080".into()
}

/// The host answers only at the address it was started with. A loopback
/// address therefore leads nowhere on any other computer.
pub(super) fn only_here(address: &str) -> bool {
    let host = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = host.split('/').next().unwrap_or_default();
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

// 32 characters without 0, o, 1 and l, so that five random bits pick one
// evenly and nobody mistakes one for another when typing it from paper.
const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// Twenty random characters (100 bits) in four groups.
pub(super) fn password() -> Option<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 20]);
    if !random(&mut bytes[..]) {
        return None;
    }
    let mut text = Zeroizing::new(String::with_capacity(23));
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && index % 5 == 0 {
            text.push('-');
        }
        text.push(char::from(LETTERS[usize::from(byte & 31)]));
    }
    Some(text)
}

#[cfg(test)]
pub(crate) mod fixture {
    use std::cell::{Cell, RefCell};

    thread_local! {
        /// Stands in for a browser without a secure random source.
        pub(crate) static BROKEN: Cell<bool> = const { Cell::new(false) };
        /// Stands in for a browser that neither saves nor copies.
        pub(crate) static REFUSED: Cell<bool> = const { Cell::new(false) };
        /// Everything that left Studio, with the file name or "clipboard".
        pub(crate) static TAKEN: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_password_is_long_random_and_easy_to_read() {
        let first = password().unwrap();
        assert_eq!(first.len(), 23);
        assert_eq!(first.split('-').map(str::len).collect::<Vec<_>>(), [5; 4]);
        assert!(
            first
                .bytes()
                .all(|b| b == b'-' || (b.is_ascii_alphanumeric() && !b"0o1l".contains(&b)))
        );
        assert_ne!(*first, *password().unwrap());
        fixture::BROKEN.set(true);
        assert!(password().is_none());
        fixture::BROKEN.set(false);
    }

    #[test]
    fn only_a_loopback_address_is_called_local() {
        for address in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://[::1]:8080",
            "http://studio.localhost",
        ] {
            assert!(only_here(address), "{address}");
        }
        for address in [
            "https://studio.example.net",
            "http://192.168.1.20:8080",
            "https://localhost.example.net",
            "http://[2001:db8::1]:8080",
        ] {
            assert!(!only_here(address), "{address}");
        }
    }
}
