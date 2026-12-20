//! Dialogs are mounted for the lifetime of an interaction. The browser manages
//! inertness and the top layer. Keep the same node when docking an inspector.
use crate::{Button, ButtonVariant, Connection, ConnectionStatus, Glyph, Scope, WriteState};
use dioxus::prelude::*;

#[cfg(target_arch = "wasm32")]
mod focus {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::JsCast;
    use web_sys::{HtmlDialogElement, HtmlElement};

    fn document() -> Option<web_sys::Document> {
        web_sys::window()?.document()
    }

    fn active() -> Option<HtmlElement> {
        document()?.active_element()?.dyn_into().ok()
    }

    pub(super) fn use_panel(id: &str, docked: bool, initial: &'static str) {
        let element = use_hook(|| Rc::new(RefCell::new(None::<HtmlDialogElement>)));
        let invoker = use_hook(active);
        let mounted = element.clone();
        let id = id.to_owned();
        use_effect(use_reactive((&docked,), move |(docked,)| {
            let Some(panel) = document()
                .and_then(|d| d.get_element_by_id(&id))
                .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
            else {
                return;
            };
            let within = active().filter(|e| panel.contains(Some(e)));
            if panel.open() {
                panel.close();
            }
            if docked {
                panel.set_open(true);
            } else if panel.show_modal().is_err() {
                // A disconnected panel must never expose an unguarded confirmation.
                return;
            }
            mounted.replace(Some(panel.clone()));
            let target = within.or_else(|| {
                if docked {
                    return None;
                }
                panel
                    .query_selector(initial)
                    .ok()
                    .flatten()
                    .or_else(|| panel.query_selector("h2").ok().flatten())
                    .and_then(|e| e.dyn_into::<HtmlElement>().ok())
            });
            if let Some(target) = target {
                let _ = target.focus();
            }
        }));
        use_drop(move || {
            if let Some(panel) = element.take() {
                let restore = panel.matches(":modal").unwrap_or(false)
                    || active().is_some_and(|e| panel.contains(Some(&e)));
                panel.close();
                if restore && let Some(origin) = invoker.filter(|e| e.is_connected()) {
                    let _ = origin.focus();
                }
            }
        });
    }

    // Also wrap Tab at the edges on browsers that include their chrome in the cycle.
    pub(super) fn cycle(id: &str, event: &KeyboardEvent) {
        let Some(panel) = document().and_then(|d| d.get_element_by_id(id)) else {
            return;
        };
        let Ok(nodes) = panel.query_selector_all("button:enabled,input:enabled:not([type=hidden]),textarea:enabled,select:enabled,a[href],summary,[tabindex='0']") else {return};
        let stops: Vec<_> = (0..nodes.length())
            .filter_map(|i| nodes.get(i)?.dyn_into::<HtmlElement>().ok())
            .filter(|e| {
                e.tab_index() >= 0
                    && e.offset_width() > 0
                    && e.closest("[inert]").ok().flatten().is_none()
            })
            .collect();
        let backwards = event.modifiers().contains(Modifiers::SHIFT);
        let focused = active();
        let boundary = if backwards {
            stops.first()
        } else {
            stops.last()
        };
        if focused.as_ref() == boundary || !focused.is_some_and(|e| stops.contains(&e)) {
            event.prevent_default();
            if let Some(target) = if backwards {
                stops.last()
            } else {
                stops.first()
            } {
                let _ = target.focus();
            }
        }
    }
}

#[component]
pub(crate) fn Panel(
    id: String,
    class: String,
    #[props(default)] docked: bool,
    initial: &'static str,
    on_dismiss: EventHandler<()>,
    children: Element,
) -> Element {
    #[cfg(target_arch = "wasm32")]
    focus::use_panel(&id, docked, initial);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = initial;
    let key_id = id.clone();
    rsx! {
        dialog { id: "{id}", class: "{class}", open: cfg!(not(target_arch = "wasm32")),
            role: if docked {"complementary"} else {"dialog"},
            aria_modal: (!docked).then_some("true"), aria_labelledby: "{id}-title",
            "data-docked": "{docked}",
            oncancel: move |event| {
                event.prevent_default();
                event.stop_propagation();
                on_dismiss.call(());
            },
            onkeydown: move |event| {
                if event.is_composing() || !event.default_action_enabled() {return;}
                if event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    on_dismiss.call(());
                } else if event.key() == Key::Tab && !docked {
                    #[cfg(target_arch = "wasm32")]
                    focus::cycle(&key_id, &event);
                    #[cfg(not(target_arch = "wasm32"))]
                    let _ = &key_id;
                }
            },
            {children}
        }
    }
}

/// Determines panel width and the initial keyboard target.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ModalKind {
    /// Start at the heading.
    #[default]
    Explanation,
    /// Focus the first enabled field.
    Form,
    /// Focus Cancel, away from the destructive action.
    Confirmation,
}

/// Conditionally mount while open. Dismissal is an intent, so owners can
/// interpose Save / Discard / Cancel before removing a dirty form.
#[component]
pub fn Modal(
    id: String,
    title: String,
    #[props(default)] kind: ModalKind,
    on_dismiss: EventHandler<()>,
    #[props(default)] pending: bool,
    actions: Option<Element>,
    children: Element,
) -> Element {
    let (class, initial) = match kind {
        ModalKind::Explanation => ("ui-modal", "h2"),
        ModalKind::Form => (
            "ui-modal ui-modal-form",
            "input:enabled:not([type=hidden]),textarea:enabled,select:enabled",
        ),
        ModalKind::Confirmation => ("ui-modal", "[data-cancel]"),
    };
    let dismiss = move |_| {
        if !pending {
            on_dismiss.call(());
        }
    };
    rsx! {
        Panel { id: id.clone(), class, initial, on_dismiss: dismiss,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", tabindex: "-1", "{title}" }
                Button { label: "Close", icon: Glyph::Close, icon_only: true, variant: ButtonVariant::Quiet, disabled: pending, on_press: dismiss }
            }
            div { class: "ui-panel-body", role: "region", aria_labelledby: "{id}-title", tabindex: "0", {children} }
            footer { class: "ui-panel-actions",
                button { class: "ui-cancel", r#type: "button", "data-cancel": "", disabled: pending, onclick: move |_| dismiss(()), "Cancel" }
                {actions}
            }
        }
    }
}

/// Intended effect, bound to the exact scope displayed when the review opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    /// Original network, environment and affected entity.
    pub scope: Scope,
    /// Verb and target, e.g. “Restart Lobby”.
    pub action: String,
    /// Plain-language consequences.
    pub effect: String,
}

/// A destructive approval. Remount to start a new review. A changed target,
/// permission or effect invalidates the open review, even if the owner updates
/// both scope props together. The server remains the authorization boundary.
#[component]
pub fn ReviewDialog(
    id: String,
    review: Review,
    active: Scope,
    connection: Connection,
    permitted: bool,
    #[props(default)] state: WriteState,
    on_confirm: EventHandler<Review>,
    on_dismiss: EventHandler<()>,
    on_compare: EventHandler<String>,
) -> Element {
    let original = use_hook(|| review.clone());
    let changed = original != review || original.scope != active;
    let blocked = changed
        || !permitted
        || !connection.is_connected()
        || !matches!(state, WriteState::Idle | WriteState::Failed { .. });
    let pending = matches!(state, WriteState::Pending { .. });
    let payload = original.clone();
    let actions = rsx! {
        Button { label: original.action.clone(), variant: ButtonVariant::Destructive,
            disabled: blocked && !pending, pending: pending.then(|| "Applying change".to_owned()),
            on_press: move |_| if !blocked { on_confirm.call(payload.clone()); } }
    };
    rsx! {
        Modal { id, title: format!("{}?", original.action), kind: ModalKind::Confirmation, on_dismiss, actions, pending,
            div { class: "ui-stack",
                strong { "{original.scope.network} · {original.scope.environment} · {original.scope.target}" }
                ConnectionStatus { connection: connection.clone() }
                p { "{original.effect}" }
                if changed { p { role: "alert", "The target or action changed. Close and review the current selection." } }
                else if !permitted { p { role: "alert", "You no longer have permission for this action." } }
                else if !connection.is_connected() { p { role: "status", "Reconnect to confirm this action." } }
                match state {
                    WriteState::Idle => rsx! {},
                    WriteState::Pending {..} => rsx! { p { role: "status", "Pending · {original.action}" } },
                    WriteState::Succeeded => rsx! { p { role: "status", "Change applied." } },
                    WriteState::Failed {message} => rsx! { p { role: "alert", "{message}" } },
                    WriteState::Conflicted {revision} => rsx! {
                        p { role: "alert", "Revision {revision} was saved. Compare your changes before retrying." }
                        Button { label: "Compare revisions", on_press: move |_| on_compare.call(revision.clone()) }
                    },
                }
            }
        }
    }
}

/// Layout role determines width and anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerKind {
    /// Start-aligned temporary sidebar.
    Navigation,
    /// End-aligned properties.
    Inspector,
    /// End-aligned assistant.
    Copilot,
}

/// A docked complementary panel or modal drawer, preserving the mounted body on
/// mode changes. Owners choose mode based on the remaining workspace width.
#[component]
pub fn Drawer(
    id: String,
    title: String,
    kind: DrawerKind,
    #[props(default)] docked: bool,
    on_dismiss: EventHandler<()>,
    footer: Option<Element>,
    children: Element,
) -> Element {
    let class = match kind {
        DrawerKind::Navigation => "ui-drawer ui-navigation",
        DrawerKind::Inspector => "ui-drawer ui-inspector",
        DrawerKind::Copilot => "ui-drawer ui-copilot",
    };
    let initial = if kind == DrawerKind::Copilot {
        "textarea:enabled,input:enabled"
    } else {
        "h2"
    };
    rsx! {
        Panel { id: id.clone(), class, initial, docked, on_dismiss,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", tabindex: "-1", "{title}" }
                Button { label: "Close", icon: Glyph::Close, icon_only: true, variant: ButtonVariant::Quiet, on_press: on_dismiss }
            }
            div { class: "ui-panel-body", role: "region", aria_labelledby: "{id}-title", tabindex: "0", {children} }
            if let Some(footer) = footer { footer { class: "ui-panel-actions", {footer} } }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui :where(.ui-modal,.ui-drawer,.ui-palette) {
  color: var(--text); background: var(--surface); padding: var(--space-6); border: 1px solid var(--edge);
  border-radius: var(--radius-dialog); box-shadow: var(--shadow-dialog); z-index: var(--layer-dialog);
  inline-size: min(480px, 100% - var(--space-8)); max-block-size: calc(100dvh - var(--space-8));
  overflow: auto; margin: auto; animation: ui-pop var(--motion-base) var(--ease-standard) }
.ui dialog::backdrop { background: var(--scrim) }
.ui dialog[open] { display: flex; flex-direction: column; gap: var(--space-5) }
.ui .ui-modal-form,.ui .ui-palette { inline-size: min(var(--layout-palette), 100% - var(--space-8)) }
.ui-panel-body { min-block-size: min(5rem,25dvh); overflow: auto; padding: var(--space-1); margin: calc(-1 * var(--space-1)) }
.ui-panel-title,.ui-panel-actions { display: flex; align-items: center; flex-wrap: wrap; flex: none; gap: var(--space-2) }
.ui-panel-title { justify-content: space-between }
.ui-panel-actions { justify-content: flex-end }
.ui-cancel,.ui-shell-action { min-block-size: var(--size-md); padding-inline: calc(var(--space-3) + var(--space-half)); border: 1px solid var(--edge); background: var(--surface) }
.ui :is(.ui-cancel,.ui-shell-action):enabled:hover { background: var(--raised); border-color: var(--accent) }
.ui :is(.ui-cancel,.ui-shell-action):enabled:active { background: var(--selected) }
.ui :is(.ui-cancel,.ui-shell-action):disabled { background: var(--canvas); border-color: var(--border); color: var(--muted) }
.ui dialog.ui-drawer { --width: var(--layout-inspector); --from: var(--space-4);
  inset: 0; margin: 0; margin-inline-start: auto; border-radius: 0; gap: 0; padding: 0;
  inline-size: min(100%, var(--width)); max-inline-size: 100%; block-size: 100dvh; max-block-size: 100dvh;
  border-width: 0; border-inline-start: 1px solid var(--edge);
  animation: ui-draw var(--motion-slow) var(--ease-standard) }
.ui dialog.ui-navigation { --width: var(--layout-drawer); --from: calc(-1 * var(--space-4)); margin-inline: 0 auto; border-inline-start: 0; border-inline-end: 1px solid var(--edge) }
.ui dialog.ui-copilot { --width: var(--layout-copilot) }
.ui dialog.ui-drawer[data-docked=true] { position: static; block-size: 100%; box-shadow: none; animation: none; border-color: var(--border) }
.ui-drawer .ui-panel-title h2 { font: var(--type-subhead); letter-spacing: var(--tracking-subhead) }
.ui-drawer :is(.ui-panel-title,.ui-panel-actions) { padding-inline: var(--space-4); min-block-size: var(--layout-bar); border-bottom: 1px solid var(--border) }
.ui-drawer .ui-panel-actions { border-top: 1px solid var(--border); border-bottom: 0 }
.ui-drawer .ui-panel-body { flex: 1; padding: var(--space-4); margin: 0 }
@keyframes ui-pop { from { opacity: 0; transform: translateY(4px) } }
@keyframes ui-draw { from { opacity: 0; transform: translateX(var(--from)) } }
@media (width < 768px) { .ui dialog.ui-drawer:not(.ui-navigation) { --width: 100% } }
@media (width < 480px) { .ui-modal .ui-panel-actions > * { flex: 1 1 100% } }
"#;
