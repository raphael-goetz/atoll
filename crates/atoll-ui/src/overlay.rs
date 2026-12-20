//! Dialogs are mounted for the lifetime of an interaction. The browser manages
//! inertness and the top layer. Keep the same node when docking an inspector.
use crate::{Button, ButtonVariant, Connection, ConnectionStatus, Glyph, Scope, WriteState};
use dioxus::prelude::*;

mod floating;
mod focus;
mod menu;
mod popover;

pub use floating::Side;
#[cfg(target_arch = "wasm32")]
pub(crate) use floating::use_window_events;
pub use menu::*;
pub use popover::*;
pub(crate) const MENU_CSS: &str = menu::CSS;

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub use gallery::*;

fn light_dismiss(
    docked: bool,
    protected: bool,
    started_outside: bool,
    ended_outside: bool,
) -> bool {
    !docked && !protected && started_outside && ended_outside
}

#[component]
pub(crate) fn Panel(
    id: String,
    class: String,
    #[props(default)] docked: bool,
    #[props(default)] protected: bool,
    #[props(default)] alert: bool,
    initial: &'static str,
    on_dismiss: EventHandler<()>,
    children: Element,
) -> Element {
    #[cfg(target_arch = "wasm32")]
    focus::use_panel(&id, docked, initial);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = initial;
    let key_id = id.clone();
    let press_id = id.clone();
    let click_id = id.clone();
    let mut pressed_outside = use_signal(|| false);
    rsx! {
        dialog { id: "{id}", class: "{class}", open: cfg!(not(target_arch = "wasm32")),
            role: if docked {"complementary"} else if alert {"alertdialog"} else {"dialog"},
            aria_modal: (!docked).then_some("true"), aria_labelledby: "{id}-title",
            aria_describedby: alert.then(|| format!("{id}-description")),
            "data-docked": "{docked}",
            onpointerdown: move |event| {
                pressed_outside.set(focus::pointer_outside(&press_id, &event));
            },
            onpointercancel: move |_| pressed_outside.set(false),
            onclick: move |event| {
                let started = pressed_outside.replace(false);
                if light_dismiss(docked, protected || alert, started, focus::click_outside(&click_id, &event)) {
                    event.stop_propagation();
                    on_dismiss.call(());
                }
            },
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
                    event.stop_propagation();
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
        ModalKind::Confirmation => ("ui-modal", "[data-cancel]:enabled"),
    };
    let dismiss = move |_| {
        if !pending {
            on_dismiss.call(());
        }
    };
    rsx! {
        Panel { id: id.clone(), class, initial, protected: kind == ModalKind::Confirmation, on_dismiss: dismiss,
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

/// A destructive choice with a short, explicit consequence. Mount on demand.
/// Cancel receives initial focus. During a pending action both buttons and
/// Escape are guarded. The owner removes the dialog after resolution.
#[component]
pub fn AlertDialog(
    id: String,
    title: String,
    description: String,
    action: String,
    on_action: EventHandler<()>,
    on_cancel: EventHandler<()>,
    cancel: Option<String>,
    pending: Option<String>,
    #[props(default)] disabled: bool,
) -> Element {
    let busy = pending.is_some();
    let dismiss = move |_| {
        if !busy {
            on_cancel.call(());
        }
    };
    rsx! {
        Panel { id: id.clone(), class: "ui-modal ui-alert-dialog", alert: true,
            initial: ".ui-panel-actions > button:first-child:enabled", on_dismiss: dismiss,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", tabindex: "-1", "{title}" }
            }
            p { id: "{id}-description", class: "ui-alert-description", "{description}" }
            footer { class: "ui-panel-actions",
                Button { label: cancel.unwrap_or_else(|| "Cancel".into()), disabled: busy, on_press: dismiss }
                Button { label: action, variant: ButtonVariant::Destructive,
                    disabled, pending, on_press: move |_| if !disabled && !busy { on_action.call(()); } }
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
    rsx! { DrawerPanel { id, title, class, initial, docked, on_dismiss, footer, children } }
}

/// Modal drawer anchored to a physical viewport edge. The title and optional
/// footer stay in view while the content scrolls.
#[component]
pub fn Sheet(
    id: String,
    title: String,
    #[props(default = Side::Right)] side: Side,
    on_dismiss: EventHandler<()>,
    footer: Option<Element>,
    children: Element,
) -> Element {
    let class = match side {
        Side::Left => "ui-drawer ui-sheet-left",
        Side::Right => "ui-drawer ui-sheet-right",
        Side::Top => "ui-drawer ui-sheet-top",
        Side::Bottom => "ui-drawer ui-sheet-bottom",
    };
    rsx! { DrawerPanel { id, title, class, initial: "h2", docked: false, on_dismiss, footer, children } }
}

#[component]
fn DrawerPanel(
    id: String,
    title: String,
    class: &'static str,
    initial: &'static str,
    docked: bool,
    on_dismiss: EventHandler<()>,
    footer: Option<Element>,
    children: Element,
) -> Element {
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
/* The last modal leaving the top layer releases the scroll lock, including
   after a route change. Docked panels and static previews never lock it. */
html:has(.ui dialog:modal),body:has(.ui dialog:modal) { overflow: hidden }
.ui :where(.ui-modal,.ui-drawer,.ui-palette,.ui-floating) {
  color: var(--text); background: var(--card,var(--surface));
  border: var(--stroke-strong,2px) solid var(--card-edge,var(--edge)); border-radius: 0;
  box-shadow: none; overscroll-behavior: contain; overflow-wrap: anywhere }
.ui :where(.ui-modal,.ui-drawer,.ui-palette) {
  z-index: var(--layer-dialog); padding: var(--space-6); margin: auto;
  inline-size: min(480px, 100% - var(--space-8)); max-block-size: calc(100dvh - var(--space-8));
  overflow: auto; animation: ui-pop var(--motion-base) var(--ease-standard) }
.ui dialog::backdrop { background: rgb(0 0 0 / 72%); animation: ui-pop var(--motion-base) var(--ease-standard) }
.ui dialog[open] { display: flex; flex-direction: column; gap: var(--space-5) }
.ui .ui-modal-form,.ui .ui-palette { inline-size: min(var(--layout-palette), 100% - var(--space-8)) }
.ui-panel-body { min-block-size: min(5rem,25dvh); overflow: auto; overscroll-behavior: contain;
  padding: var(--space-1); margin: calc(-1 * var(--space-1)) }
.ui-panel-title,.ui-panel-actions { display: flex; align-items: center; flex-wrap: wrap; flex: none; gap: var(--space-2) }
.ui-panel-title { justify-content: space-between }
.ui-panel-title h2 { flex: 1 1 0; font: 400 2.125rem/1.05 var(--font-display,ui-monospace);
  letter-spacing: normal; text-wrap: balance }
.ui-panel-actions { justify-content: flex-end }
.ui-alert-description { color: var(--muted); font: var(--type-lead) }
.ui-alert-dialog .ui-panel-actions { padding-block-start: var(--space-4); border-block-start: 1px solid var(--card-edge,var(--border)) }
.ui-cancel,.ui-shell-action { min-block-size: max(var(--ui-target),var(--size-md)); padding-inline: calc(var(--space-3) + var(--space-half));
  border: 1px solid var(--edge); border-radius: 0; background: var(--surface) }
.ui .ui-cancel { font: 400 1rem/1.25 var(--font-pixel,ui-monospace); text-transform: uppercase; letter-spacing: normal }
.ui-overlay-samples .ui-force-focus .ui-panel-actions > button:first-child {
  outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui-overlay-samples .ui-force-hover .ui-cancel { background: var(--raised); border-color: var(--edge-strong,var(--text)) }
.ui-overlay-samples .ui-force-active .ui-cancel { background: var(--selected) }
.ui :is(.ui-cancel,.ui-shell-action):enabled:hover { background: var(--raised); border-color: var(--edge-strong,var(--text)) }
.ui :is(.ui-cancel,.ui-shell-action):enabled:active { background: var(--selected) }
.ui :is(.ui-cancel,.ui-shell-action):disabled { background: var(--canvas); border-color: var(--border); color: var(--muted) }
.ui dialog.ui-drawer { --drawer-width: var(--layout-inspector); --drawer-x: var(--space-4); --drawer-y: 0px;
  inset: 0; margin: 0; margin-inline-start: auto; gap: 0; padding: 0;
  inline-size: min(100%, var(--drawer-width)); max-inline-size: 100%; block-size: 100dvh; max-block-size: 100dvh;
  animation: ui-draw var(--motion-slow) var(--ease-standard) }
.ui dialog.ui-navigation { --drawer-width: var(--layout-drawer); margin-inline: 0 auto }
.ui dialog.ui-copilot { --drawer-width: var(--layout-copilot) }
.ui dialog.ui-sheet-left { margin: 0 auto 0 0 }
.ui dialog.ui-sheet-right { margin: 0 0 0 auto }
.ui dialog:is(.ui-navigation:dir(ltr),.ui-inspector:dir(rtl),.ui-copilot:dir(rtl),.ui-sheet-left) {
  --drawer-x: calc(-1 * var(--space-4)) }
.ui dialog:is(.ui-sheet-top,.ui-sheet-bottom) {
  --drawer-width: 100%; --drawer-x: 0px; --drawer-y: var(--space-4);
  block-size: fit-content; max-block-size: 80dvh; margin: auto 0 0 }
.ui dialog.ui-sheet-top { margin: 0 0 auto; --drawer-y: calc(-1 * var(--space-4)) }
.ui dialog.ui-drawer[data-docked=true] { position: static; block-size: 100%; animation: none }
.ui-drawer .ui-panel-title h2,.ui-popover .ui-panel-title h2 { font-size: 1.75rem }
.ui-drawer :is(.ui-panel-title,.ui-panel-actions) { padding: var(--space-2) var(--space-4);
  min-block-size: var(--layout-bar); border-block-end: 1px solid var(--card-edge,var(--border)) }
.ui-drawer .ui-panel-actions { border-block-start: 1px solid var(--card-edge,var(--border)); border-block-end: 0 }
.ui-drawer .ui-panel-body { flex: 1 1 auto; padding: var(--space-4); margin: 0 }
.ui-floating { position: fixed; top: 0; left: 0; z-index: var(--layer-popover); margin: 0;
  max-inline-size: calc(100vw - var(--space-4)); max-block-size: calc(100dvh - var(--space-4));
  overflow: auto; animation: ui-pop var(--motion-base) var(--ease-standard) }
.ui-popover-root,.ui-tooltip-root { display: inline-flex; flex-direction: column; align-items: flex-start; inline-size: fit-content; max-inline-size: 100% }
.ui-popover { display: grid; gap: var(--space-3); padding: var(--space-4); inline-size: 20rem }
.ui-tooltip { padding: var(--space-2) var(--space-3); inline-size: max-content;
  max-inline-size: min(32ch,100vw - var(--space-4)); font: var(--type-body) }
.ui-force-hover :is(.ui-popover-root,.ui-tooltip-root) > button:enabled { border-color: var(--edge-strong,var(--text)) }
.ui-force-focus :is(.ui-popover-root,.ui-tooltip-root) > button:enabled {
  outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui-force-active :is(.ui-popover-root,.ui-tooltip-root) > button:enabled { background: var(--selected) }
.gallery .ui-floating { position: static; max-inline-size: 100%; max-block-size: none; margin-block-start: var(--space-2) }
@keyframes ui-pop { from { opacity: 0 } }
@keyframes ui-draw { from { opacity: 0; transform: translate(var(--drawer-x),var(--drawer-y)) } }
@media (width < 768px) {
  .ui dialog:modal:is(.ui-modal,.ui-palette,.ui-drawer) {
    inset: 0; margin: 0; inline-size: 100%; max-inline-size: 100%; block-size: 100dvh; max-block-size: 100dvh }
  .ui dialog:is(.ui-modal,.ui-palette) { padding: var(--space-4) }
  .ui-modal:modal .ui-panel-body { flex: 1 1 auto }
  .ui-modal:modal .ui-panel-actions { margin-block-start: auto }
}
@media (width < 480px) { .ui-modal .ui-panel-actions > * { flex: 1 1 100% } }
@media (prefers-reduced-motion: reduce) { .ui dialog::backdrop { animation: none } }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
fn render(root: fn() -> Element) -> String {
    let mut dom = VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_outside_click_dismisses_an_unprotected_floating_panel() {
        assert!(light_dismiss(false, false, true, true));
        assert!(!light_dismiss(false, true, true, true));
        assert!(!light_dismiss(true, false, true, true));
        assert!(!light_dismiss(false, false, true, false));
        assert!(!light_dismiss(false, false, false, true));
    }

    #[test]
    fn alert_is_described_and_both_choices_use_shared_buttons() {
        let html = render(|| {
            rsx! {
                AlertDialog { id: "drop", title: "Discard this draft?", description: "You cannot recover it.",
                    action: "Discard", on_action: |_| {}, on_cancel: |_| {} }
            }
        });
        for part in [
            "role=\"alertdialog\"",
            "aria-modal=\"true\"",
            "aria-labelledby=\"drop-title\"",
            "aria-describedby=\"drop-description\"",
            "id=\"drop-description\"",
            "id=\"drop-title\"",
            "class=\"ui-modal ui-alert-dialog\"",
            "data-variant=\"neutral\"",
            "data-variant=\"destructive\"",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
        assert_eq!(html.matches("class=\"ui-btn\"").count(), 2);
        assert!(html.find(">Cancel<").unwrap() < html.find(">Discard<").unwrap());
    }

    #[test]
    fn pending_alert_and_review_do_not_offer_another_confirmation() {
        let html = render(|| {
            let scope = Scope {
                network: "Reef".into(),
                environment: "Preview".into(),
                target: "Lobby".into(),
            };
            rsx! {
                AlertDialog { id: "drop", title: "Discard?", description: "This clears the draft.",
                    action: "Discard", pending: "Discarding", on_action: |_| {}, on_cancel: |_| {} }
                ReviewDialog {
                    id: "restart", active:scope.clone(), permitted:true, connection:Connection::Connected,
                    review:Review { scope, action:"Restart".into(), effect:"Players will queue.".into() },
                    state:WriteState::Pending { request_id: 8 }, on_confirm: |_| {}, on_dismiss: |_| {}, on_compare: |_| {}
                }
            }
        });
        assert!(html.contains("Reef · Preview · Lobby"));
        assert!(html.contains("aria-labelledby=\"restart-title\""));
        assert_eq!(html.matches("aria-busy=\"true\"").count(), 2);
        assert_eq!(html.matches("aria-disabled=\"true\"").count(), 2);
        assert_eq!(html.matches("disabled=true").count(), 3);
    }

    #[test]
    fn floating_panels_are_modal_and_docking_restores_a_landmark() {
        let html = render(|| {
            rsx! {
                Modal { id: "form", title: "Map name", kind:ModalKind::Form, on_dismiss: |_| {}, "Edit" }
                Drawer { id: "tools", title: "Tools", kind: DrawerKind::Inspector, on_dismiss: |_| {}, "Edit" }
                Drawer { id: "dock", title: "Properties", kind: DrawerKind::Inspector, docked:true, on_dismiss: |_| {}, "Edit" }
                for side in [Side::Top, Side::Bottom, Side::Left, Side::Right] {
                    Sheet { id: format!("{side:?}").to_lowercase(), side, title:"Tools", on_dismiss: |_| {}, "Edit" }
                }
            }
        });
        assert_eq!(html.matches("role=\"dialog\"").count(), 6);
        assert_eq!(html.matches("aria-modal=\"true\"").count(), 6);
        assert!(html.contains("role=\"complementary\" aria-labelledby=\"dock-title\""));
        assert!(html.contains("class=\"ui-modal ui-modal-form\""));
        for id in ["top", "bottom", "left", "right", "form", "tools"] {
            assert!(html.contains(&format!("aria-labelledby=\"{id}-title\"")));
            assert!(html.contains(&format!("id=\"{id}-title\" tabindex=\"-1\"")));
        }
        for side in ["top", "bottom", "left", "right"] {
            assert!(html.contains(&format!("ui-drawer ui-sheet-{side}")));
        }
        for rule in [
            "html:has(.ui dialog:modal)",
            "dialog::backdrop",
            "var(--stroke-strong,2px)",
            "var(--font-display,",
            "border-radius: 0",
            "block-size: 100dvh",
            "prefers-reduced-motion",
        ] {
            assert!(CSS.contains(rule));
        }
    }
}
