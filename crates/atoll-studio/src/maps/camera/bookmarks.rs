//! Local camera presets contain only view state. Opening a shared route always
//! goes through the normal scoped revision page and its authorization checks.

use std::collections::BTreeMap;

use atoll_mapview::camera::Camera;
use atoll_types::NetworkId;
use atoll_ui::{Button, ButtonVariant, ControlSize, TextField};
use dioxus::prelude::*;

use super::Selection;

type Presets = BTreeMap<String, String>;
const MAX_PRESETS: usize = 32;

fn storage_key(network: Option<NetworkId>, selection: &Selection) -> String {
    let scope = network.map_or_else(|| "installation".into(), |id| id.to_string());
    format!(
        "atoll.camera.v1/{scope}/{}/{}",
        selection.map, selection.revision
    )
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}

#[cfg(target_arch = "wasm32")]
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn load(_key: &str, _revision: &str) -> Presets {
    #[cfg(target_arch = "wasm32")]
    if let Some(raw) = storage().and_then(|store| store.get_item(_key).ok().flatten())
        && raw.len() <= 256 * 1024
        && let Ok(saved) = serde_json::from_str::<Presets>(&raw)
    {
        return saved
            .into_iter()
            .filter(|(name, token)| valid_name(name) && Camera::restore(token, _revision).is_some())
            .take(MAX_PRESETS)
            .collect();
    }
    Presets::new()
}

fn persist(_key: &str, _presets: &Presets, _message: &'static str) -> &'static str {
    #[cfg(target_arch = "wasm32")]
    if let Some(store) = storage()
        && let Ok(json) = serde_json::to_string(_presets)
        && store.set_item(_key, &json).is_ok()
    {
        return _message;
    }
    "Browser storage is unavailable. This change lasts until you leave the viewer."
}

fn absolute(path: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    if let Some(origin) = web_sys::window().and_then(|w| w.location().origin().ok()) {
        return format!("{origin}{path}");
    }
    path.to_owned()
}

#[component]
pub(super) fn Bookmarks(
    selection: Selection,
    network: Option<NetworkId>,
    camera: Signal<Camera>,
    dimension: Signal<String>,
    on_restore: EventHandler<(Camera, String)>,
) -> Element {
    let key = storage_key(network, &selection);
    let mut presets = use_signal(|| load(&key, &selection.revision));
    let mut name = use_signal(String::new);
    let mut message = use_signal(|| "");
    let mut error = use_signal(|| None::<String>);
    let token = camera().bookmark(&selection.revision, &dimension());
    let link = absolute(&selection.route(network, Some(token.clone())).to_string());
    let save_key = key.clone();
    rsx! {
        div { class: "ui-row",
            TextField { id: "map-bookmark-name", label: "Bookmark name", value: name(),
                error: error(), size: ControlSize::Small,
                on_edit: move |input| { name.set(input); error.set(None); message.set(""); } }
            Button { label: "Save bookmark", size: ControlSize::Small,
                on_press: move |_| {
                    let label = name().trim().to_owned();
                    let problem = if !valid_name(&label) {
                        Some("Enter a name of 1–64 bytes without control characters.")
                    } else if presets.read().contains_key(&label) {
                        Some("This name is in use. Choose another name.")
                    } else if presets.read().len() >= MAX_PRESETS {
                        Some("Remove a bookmark before saving another.")
                    } else {
                        None
                    };
                    if let Some(problem) = problem {
                        error.set(Some(problem.into()));
                        super::focus("map-bookmark-name");
                        return;
                    }
                    presets.write().insert(label, token.clone());
                    name.set(String::new());
                    message.set(persist(&save_key, &presets.read(), "Bookmark saved in this browser."));
                }
            }
        }
        p { class: "ui-caption", role: "status", "{message}" }
        if !presets.read().is_empty() {
            ul { class: "ui-stack", aria_label: "Bookmarks for this revision",
                for (name, token) in presets() {
                    li { key: "{name}", class: "ui-row",
                        Button { label: "Restore {name}", size: ControlSize::Small,
                            on_press: {
                                let revision = selection.revision.clone();
                                move |_| {
                                    if let Some(view) = Camera::restore(&token, &revision) {
                                        on_restore.call(view);
                                    }
                                }
                            }
                        }
                        Button { label: "Remove {name}", variant: ButtonVariant::Quiet, size: ControlSize::Small,
                            on_press: {
                                let key = key.clone();
                                move |_| {
                                    presets.write().remove(&name);
                                    error.set(None);
                                    message.set(persist(&key, &presets.read(), "Bookmark removed."));
                                    super::focus("map-bookmark-name");
                                }
                            }
                        }
                    }
                }
            }
        }
        TextField { id: "map-camera-link", label: "Camera link", value: link.clone(), read_only: true,
            size: ControlSize::Small, on_edit: |_| {},
            hint: "Copy this address to share the current view. Recipients need permission to read the map." }
        a { href: link, target: "_blank", rel: "noopener noreferrer", "Open camera link in a new tab" }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn selection() -> Selection {
        Selection {
            map: "fixture".into(),
            branch: "main".into(),
            revision: "a".repeat(64),
        }
    }

    #[component]
    fn Fixture() -> Element {
        let camera = use_signal(Camera::default);
        let dimension = use_signal(|| "minecraft:overworld".to_owned());
        rsx! {
            Bookmarks { selection: selection(), network: None, camera, dimension, on_restore: |_| {} }
        }
    }

    #[test]
    fn bookmarks_and_links_are_revision_specific() {
        let selected = selection();
        let other = Selection {
            revision: "b".repeat(64),
            ..selection()
        };
        assert_ne!(storage_key(None, &selected), storage_key(None, &other));
        assert_ne!(
            storage_key(None, &selected),
            storage_key(Some(NetworkId::generate()), &selected)
        );
        let html = dioxus::ssr::render_element(rsx! { Fixture {} });
        assert!(html.contains("Save bookmark"));
        assert!(html.contains("Camera link"));
        assert!(html.contains(&format!("/maps/fixture/main/{}", selected.revision)));
    }
}
