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
/// Use `commands` for responsive actions. The original `actions` slot accepts
/// custom controls and metadata beside the title.
///
/// Full screen is a square button after the heading, named by its tooltip and
/// accessible label. It fits every pane width, stays in reading order and
/// never moves into **More**. A pane without commands or search has no toolbar.
#[component]
pub fn PaneFrame(
    title: String,
    label: Option<String>,
    actions: Option<Element>,
    #[props(default)] commands: Vec<ToolbarAction>,
    search: Option<Element>,
    children: Element,
) -> Element {
    let label = label.unwrap_or_else(|| title.clone());
    let scope = dioxus::core::current_scope_id();
    let active = use_signal(|| false);
    let mut failed = use_signal(|| false);
    #[cfg(target_arch = "wasm32")]
    use_full_screen(scope, active, failed);
    let standalone = commands.is_empty() && search.is_none();
    let (screen, glyph) = if active() {
        ("Exit full screen", Glyph::ExitFullScreen)
    } else {
        ("Full screen", Glyph::FullScreen)
    };
    rsx! {
        section {
            class: "ui-pane", aria_label: "{label}", id: dom_id(scope),
            header { class: "ui-pane-bar ui-pane-header", "data-standalone": "{standalone}",
                div { class: "ui-row ui-pane-heading",
                    h3 { "{title}" }
                    {actions}
                }
                Button { label: screen, icon: glyph, icon_only: true, size: ControlSize::Small,
                    on_press: move |_| failed.set(!toggle_full_screen(scope)) }
                if !standalone {
                    Toolbar { label: "{label} actions", actions: commands, {search} }
                }
            }
            if failed() {
                span { class: "ui-pane-foot", role: "status", "Full screen is unavailable in this browser." }
            }
            {children}
        }
    }
}
