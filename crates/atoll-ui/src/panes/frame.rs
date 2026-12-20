use super::*;

fn dom_id(scope: ScopeId) -> String {
    format!("ui-pane-scope-{}", scope.0)
}

// Listen on the frame itself. Escape and browser UI can end full screen without
// a button press, and a denied request must never leave the button pressed.
#[cfg(target_arch = "wasm32")]
fn use_full_screen(scope: ScopeId, mut active: Signal<bool>, mut failed: Signal<bool>) {
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::{JsCast, closure::Closure};
    let panel = use_hook(|| Rc::new(RefCell::new(None::<web_sys::Element>)));
    let changed = use_callback(move |event: web_sys::Event| {
        active.set(
            element(&dom_id(scope)).is_some_and(|p| p.matches(":fullscreen").unwrap_or(false)),
        );
        failed.set(event.type_() == "fullscreenerror");
    });
    let update = use_hook(move || {
        Rc::new(Closure::<dyn FnMut(web_sys::Event)>::new(move |event| {
            changed.call(event)
        }))
    });
    let listen = update.clone();
    let mounted = panel.clone();
    use_effect(move || {
        if let Some(panel) = element(&dom_id(scope)) {
            for event in ["fullscreenchange", "fullscreenerror"] {
                let _ = panel.add_event_listener_with_callback(
                    event,
                    listen.as_ref().as_ref().unchecked_ref(),
                );
            }
            mounted.replace(Some(panel));
        }
    });
    use_drop(move || {
        if let Some(panel) = panel.take() {
            for event in ["fullscreenchange", "fullscreenerror"] {
                let _ = panel.remove_event_listener_with_callback(
                    event,
                    update.as_ref().as_ref().unchecked_ref(),
                );
            }
        }
    });
}

fn toggle_full_screen(_scope: ScopeId) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(panel) = element(&dom_id(_scope))
        && let Some(document) = panel.owner_document()
    {
        if document.fullscreen_element().as_ref() == Some(&panel) {
            document.exit_fullscreen();
            return true;
        }
        return document.fullscreen_enabled() && panel.request_fullscreen().is_ok();
    }
    false
}

/// Square work surface with a named action toolbar. The same mounted pane,
/// including its scroll position and unsaved controls, enters full screen.
/// Supply a more specific accessible label when several titles are identical.
#[component]
pub fn PaneFrame(
    title: String,
    label: Option<String>,
    actions: Option<Element>,
    children: Element,
) -> Element {
    let label = label.unwrap_or_else(|| title.clone());
    let scope = dioxus::core::current_scope_id();
    let active = use_signal(|| false);
    let mut failed = use_signal(|| false);
    #[cfg(target_arch = "wasm32")]
    use_full_screen(scope, active, failed);
    rsx! {
        section {
            class: "ui-pane", aria_label: "{label}", id: dom_id(scope),
            header { class: "ui-pane-bar",
                h3 { "{title}" }
                PaneToolbar { label: "{label} actions",
                    {actions}
                    Button {
                        size: ControlSize::Small, label: if active() { "Exit full screen" } else { "Full screen" },
                        on_press: move |_| failed.set(!toggle_full_screen(scope)),
                    }
                }
                if failed() {
                    span { role: "status", "Full screen is unavailable in this browser." }
                }
            }
            {children}
        }
    }
}

// Buttons share one Tab stop. Preserve native cursor and menu keys on the
// search and filter controls, which have their own Tab stops.
#[cfg(target_arch = "wasm32")]
fn rove(scope: ScopeId, event: Option<&KeyboardEvent>) {
    use wasm_bindgen::JsCast;
    use web_sys::HtmlElement;
    let Some(bar) = element(&dom_id(scope)) else {
        return;
    };
    let Ok(nodes) = bar.query_selector_all("button:enabled") else {
        return;
    };
    let buttons: Vec<_> = (0..nodes.length())
        .filter_map(|i| nodes.get(i)?.dyn_into::<HtmlElement>().ok())
        .collect();
    let count = buttons.len();
    if count == 0 {
        return;
    }
    let focus = bar.owner_document().and_then(|d| d.active_element());
    let current = buttons
        .iter()
        .position(|b| Some(b.as_ref()) == focus.as_ref());
    let next = if let Some(event) = event {
        let Some(index) = current else { return };
        let rtl = bar.matches(":dir(rtl)").unwrap_or(false);
        let next = match event.key() {
            Key::Home => 0,
            Key::End => count - 1,
            Key::ArrowLeft | Key::ArrowRight => {
                if (event.key() == Key::ArrowRight) ^ rtl {
                    (index + 1) % count
                } else {
                    (index + count - 1) % count
                }
            }
            _ => return,
        };
        event.prevent_default();
        event.stop_propagation();
        next
    } else {
        current
            .or_else(|| buttons.iter().position(|b| b.tab_index() == 0))
            .unwrap_or_default()
    };
    for (index, button) in buttons.iter().enumerate() {
        button.set_tab_index(if index == next { 0 } else { -1 });
    }
    if event.is_some() {
        let _ = buttons[next].focus();
    }
}

#[component]
pub(super) fn PaneToolbar(label: String, children: Element) -> Element {
    let scope = dioxus::core::current_scope_id();
    #[cfg(target_arch = "wasm32")]
    dioxus::core::queue_effect(move || rove(scope, None));
    rsx! {
        div {
            class: "ui-pane-tools", role: "toolbar", aria_label: "{label}", id: dom_id(scope),
            onfocusin: move |_| {
                #[cfg(target_arch = "wasm32")]
                rove(scope, None);
            },
            onkeydown: move |event| {
                if event.default_action_enabled() && !event.is_composing() && event.modifiers().is_empty() {
                    #[cfg(target_arch = "wasm32")]
                    rove(scope, Some(&event));
                }
            },
            {children}
        }
    }
}
