//! The host puts an explicit choice on the document before first paint.
//! Without one, the stylesheet follows the system even while WASM loads.

use atoll_ui::{ThemePicker, ThemePreference};
use dioxus::prelude::*;

pub(super) fn use_preference() {
    let preference = use_signal(|| {
        #[cfg(target_arch = "wasm32")]
        {
            web_sys::window()
                .and_then(|window| window.document())
                .and_then(|doc| doc.document_element())
                .and_then(|root| root.get_attribute("data-theme"))
                .map_or_else(ThemePreference::default, |value| {
                    ThemePreference::from_name(&value)
                })
        }
        #[cfg(not(target_arch = "wasm32"))]
        ThemePreference::default()
    });
    use_context_provider(|| preference);
}

#[cfg(target_arch = "wasm32")]
fn choose(preference: ThemePreference) {
    use web_sys::wasm_bindgen::JsCast;

    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(doc) = window.document() else { return };
    if let Some(root) = doc.document_element() {
        let _ = match preference {
            ThemePreference::System => root.remove_attribute("data-theme"),
            _ => root.set_attribute("data-theme", preference.name()),
        };
    }

    // Write only after a user action. A browser can block cookie access or
    // reject the write without affecting the active choice in this tab.
    if let Some(html) = doc.dyn_ref::<web_sys::HtmlDocument>() {
        let secure = if window
            .location()
            .protocol()
            .is_ok_and(|scheme| scheme == "https:")
        {
            "; Secure"
        } else {
            ""
        };
        let _ = html.set_cookie(&format!(
            "atoll_theme={}; Path=/; Max-Age=31536000; SameSite=Strict{secure}",
            preference.name()
        ));
    }
}

#[component]
pub(super) fn Palette() -> Element {
    let mut preference = use_context::<Signal<ThemePreference>>();
    rsx! {
        ThemePicker { preference: preference(), on_change: move |choice| {
            #[cfg(target_arch = "wasm32")]
            choose(choice);
            preference.set(choice);
        } }
    }
}
