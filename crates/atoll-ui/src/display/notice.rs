//! Persistent feedback. Controls stay outside the live region so a changed
//! action label never causes the whole message to be announced again.

use crate::{Button, ControlSize, Glyph, Icon};
use dioxus::prelude::*;

/// Urgency and visual treatment for an [`Alert`] or [`Banner`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlertTone {
    /// Routine information.
    #[default]
    Info,
    /// A confirmed result.
    Success,
    /// A condition to review when convenient.
    Warning,
    /// A failure that needs immediate attention.
    Danger,
}

/// Shared content and owner-controlled actions for [`Alert`] and [`Banner`].
#[derive(Props, Clone, PartialEq)]
pub struct AlertProps {
    /// Short summary of what changed.
    pub title: String,
    /// Consequences and any next step.
    pub body: String,
    /// Defaults to [`AlertTone::Info`].
    #[props(default)]
    pub tone: AlertTone,
    /// Optional links or buttons, in reading order.
    pub actions: Option<Element>,
    /// Show a dismiss button. The owner removes the message and restores focus.
    pub on_dismiss: Option<EventHandler<()>>,
}

/// Feedback close to its subject, with actions underneath the explanation.
#[component]
pub fn Alert(props: AlertProps) -> Element {
    notice("ui-alert", props)
}

/// Feedback across a section, with actions beside the explanation when space permits.
#[component]
pub fn Banner(props: AlertProps) -> Element {
    notice("ui-banner", props)
}

fn notice(class: &str, props: AlertProps) -> Element {
    let (tone, glyph) = match props.tone {
        AlertTone::Info => ("info", Glyph::Chat),
        AlertTone::Success => ("success", Glyph::Check),
        AlertTone::Warning => ("warning", Glyph::Warning),
        AlertTone::Danger => ("danger", Glyph::Warning),
    };
    // Let role=alert supply the assertive announcement. A second assertive
    // declaration can cause duplicate speech on some screen readers.
    let (role, live) = if props.tone == AlertTone::Danger {
        ("alert", None)
    } else {
        ("status", Some("polite"))
    };
    rsx! {
        div { class: "ui-notice {class}", "data-tone": tone,
            div { class: "ui-notice-main",
                div { class: "ui-notice-copy", role, aria_live: live, aria_atomic: "true",
                    div { class: "ui-row",
                        span { class: "ui-notice-kind", Icon { glyph } "{props.tone:?}" }
                        strong { class: "ui-notice-title", "{props.title}" }
                    }
                    p { "{props.body}" }
                }
                if let Some(actions) = props.actions {
                    div { class: "ui-row ui-notice-actions", {actions} }
                }
            }
            if let Some(on_dismiss) = props.on_dismiss {
                Button {
                    label: "Dismiss {props.title}", icon: Glyph::Close, icon_only: true,
                    size: ControlSize::Small, on_press: on_dismiss,
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-notice {
    display:flex; align-items:flex-start; gap:var(--space-3); inline-size:100%;
    padding:var(--space-3) var(--space-4); overflow-wrap:anywhere;
    background:var(--info-soft); color:var(--info); border:var(--stroke-hairline) solid var(--border);
}
.ui-notice[data-tone=success] { background:var(--success-soft); color:var(--success) }
.ui-notice[data-tone=danger] { background:var(--danger-soft); color:var(--danger) }
.ui-notice[data-tone=warning] {
    background:var(--tag-yellow); color:var(--on-tag-yellow);
    --focus:var(--on-tag-yellow);
}
.ui-notice-main { flex:1; display:flex; flex-direction:column; gap:var(--space-3) }
.ui-banner { align-items:center; padding-block:var(--space-4) }
.ui-banner .ui-notice-main { flex-flow:row wrap; align-items:center }
.ui-banner .ui-notice-copy { flex:1 1 24rem }
.ui-notice-copy { display:grid; gap:var(--space-1) }
.ui-notice-kind {
    display:inline-flex; gap:var(--space-1); align-items:center;
    font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none;
}
.ui-notice-title { font:var(--type-body); font-weight:600; letter-spacing:var(--tracking-body) }
.ui-notice-actions > a:not(.ui-btn) { color:inherit }
/* A busy transparent action has no hover fill. Keep the notice ink even
   with the pointer still over it after activation. */
.ui-notice-actions > .ui-btn:is(
    [data-variant=quiet],[data-variant=ghost],[data-variant=link]
):not(:disabled,[aria-pressed=true]):is([aria-busy=true],:not(:hover,:active,[aria-disabled=true])) {
    color:inherit;
}
.ui-preview-hover > .ui-notice > .ui-btn { border-color:var(--edge-strong) }
.ui-preview-press > .ui-notice > .ui-btn {
    color:var(--accent); background:var(--selected); border-color:var(--accent);
}
.ui-preview-focus > .ui-notice > .ui-btn {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_danger_interrupts_and_each_tone_has_a_text_equivalent() {
        for (tone, name, role) in [
            (AlertTone::Info, "info", "status"),
            (AlertTone::Success, "success", "status"),
            (AlertTone::Warning, "warning", "status"),
            (AlertTone::Danger, "danger", "alert"),
        ] {
            let html = dioxus::ssr::render_element(rsx! {
                Alert { title: "Lobby", body: "Check capacity.", tone }
                Banner { title: "Lobby", body: "Check capacity.", tone }
            });
            assert!(html.contains("ui-notice ui-alert"));
            assert!(html.contains("ui-notice ui-banner"));
            assert_eq!(html.matches(&format!("data-tone=\"{name}\"")).count(), 2);
            assert_eq!(html.matches(&format!("role=\"{role}\"")).count(), 2);
            assert_eq!(
                html.matches("aria-live=\"polite\"").count(),
                if role == "status" { 2 } else { 0 }
            );
            assert_eq!(html.matches("aria-atomic=\"true\"").count(), 2);
            assert_eq!(html.matches(&format!("{tone:?}")).count(), 2);
            assert!(!html.contains("<button"));
        }
    }

    #[test]
    fn dismissal_and_actions_are_outside_the_live_message() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                Banner {
                    title: "Build paused", body: "Resolve the conflict.",
                    actions: rsx! { a { href: "#diff", "Review changes" } },
                    on_dismiss: |_| {},
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("data-tone=\"info\""));
        assert!(
            html.contains("Resolve the conflict.</p></div><div class=\"ui-row ui-notice-actions\"")
        );
        assert!(html.contains("Review changes"));
        assert!(html.contains("type=\"button\""));
        assert!(html.contains("aria-label=\"Dismiss Build paused\""));
    }
}
