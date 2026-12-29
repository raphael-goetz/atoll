use super::floating::{Side, use_outside, use_position, use_tooltip_escape};
use crate::{Button, ButtonVariant, Glyph, Icon, focus_id};
use dioxus::prelude::*;

/// A non-modal, named dialog beside a disclosure button. The heading receives
/// focus on open. Escape and Close return to the trigger. Tab and pointer
/// interactions outside dismiss without moving focus back. An optional
/// decorative `icon` precedes the visible trigger label. For a narrow toolbar,
/// `compact_label` replaces the visible text while retaining the full name.
/// An empty one leaves only the icon.
#[component]
pub fn Popover(
    id: String,
    label: String,
    title: String,
    icon: Option<Glyph>,
    compact_label: Option<String>,
    #[props(default)] side: Side,
    #[props(default)] initial_open: bool,
    expanded: Option<Signal<bool>>,
    #[props(default)] disabled: bool,
    children: Element,
) -> Element {
    let local = use_signal(|| initial_open);
    let mut expanded = expanded.unwrap_or(local);
    use_effect(use_reactive((&disabled,), move |(disabled,)| {
        if disabled {
            expanded.set(false);
        }
    }));
    let open = expanded() && !disabled;
    let trigger = format!("{id}-trigger");
    let origin = trigger.clone();
    let close = use_callback(move |()| {
        expanded.set(false);
        focus_id(&origin);
    });
    rsx! {
        div {
            id: "{id}", class: "ui-popover-root",
            onkeydown: move |event| {
                if open && !event.is_composing() && event.default_action_enabled() && event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    close.call(());
                }
            },
            button {
                id: trigger, r#type: "button", class: "ui-btn", "data-size": "md",
                "data-variant": if compact_label.is_some() { "ghost" } else { "neutral" },
                aria_label: compact_label.as_ref().map(|_| label.clone()),
                aria_haspopup: "dialog", aria_expanded: "{open}", aria_controls: open.then(|| format!("{id}-panel")),
                disabled, onclick: move |_| if !disabled { expanded.set(!open); },
                if let Some(glyph) = icon { Icon { glyph } }
                if compact_label.as_deref() != Some("") {
                    span { class: "ui-btn-text", title: "{label}", span { {compact_label.as_deref().unwrap_or(&label)} } }
                }
                if compact_label.is_none() {
                    Icon { glyph: if open { Glyph::ChevronUp } else { Glyph::ChevronDown } }
                }
            }
            if open {
                PopoverBody { id: id.clone(), title, side, on_close: close, on_outside: move |_| expanded.set(false), children }
            }
        }
    }
}

#[component]
fn PopoverBody(
    id: String,
    title: String,
    side: Side,
    on_close: EventHandler<()>,
    on_outside: EventHandler<()>,
    children: Element,
) -> Element {
    let panel = format!("{id}-panel");
    let heading = format!("{id}-title");
    let placement = use_position(&format!("{id}-trigger"), &panel, side, None);
    use_outside(&id, on_outside);
    use_effect(move || focus_id(&heading));
    rsx! {
        div { id: panel, class: "ui-floating ui-popover", role: "dialog", aria_labelledby: "{id}-title", ..placement,
            header { class: "ui-panel-title",
                // Both adjacent stops belong to this disclosure (the trigger
                // and Close). Let native Tab find them before a containing
                // modal tries to wrap from a non-tabbable heading.
                h2 { id: "{id}-title", tabindex: "-1",
                    onkeydown: move |event| if event.key() == Key::Tab { event.stop_propagation(); },
                    "{title}"
                }
                Button { label: "Close", icon: Glyph::Close, icon_only: true, variant: ButtonVariant::Quiet, on_press: on_close }
            }
            {children}
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Interest {
    hover: bool,
    focus: bool,
    dismissed: bool,
}

impl Interest {
    fn show(self) -> bool {
        !self.dismissed && (self.hover || self.focus)
    }
}

/// A visibly labeled action with an additional plain-text hint. Focus shows
/// the hint immediately, pointing waits `delay_ms` (default 400). Essential
/// instructions belong in the surrounding view. The hint never takes focus.
#[component]
pub fn Tooltip(
    id: String,
    label: String,
    text: String,
    on_press: EventHandler<()>,
    icon: Option<Glyph>,
    #[props(default = Side::Top)] side: Side,
    #[props(default = 400)] delay_ms: u32,
    #[props(default)] initial_open: bool,
    #[props(default)] disabled: bool,
) -> Element {
    let mut interest = use_signal(|| Interest {
        hover: initial_open,
        ..Interest::default()
    });
    #[cfg(target_arch = "wasm32")]
    let visible = {
        let mut visible = use_signal(|| initial_open);
        let mut timer = use_signal(|| None::<dioxus::core::Task>);
        use_effect(use_reactive(
            (&disabled, &delay_ms),
            move |(disabled, delay_ms)| {
                if let Some(task) = timer.take() {
                    task.cancel();
                }
                let state = interest();
                let show = !disabled && state.show();
                if show == *visible.peek() {
                    return;
                }
                if disabled || state.dismissed || state.focus {
                    visible.set(show);
                } else {
                    // Grace period lets the pointer cross the offset to the hint.
                    let wait = if show { delay_ms } else { 150 };
                    timer.set(Some(spawn(async move {
                        gloo_timers::future::TimeoutFuture::new(wait).await;
                        visible.set(show);
                        timer.set(None);
                    })));
                }
            },
        ));
        visible()
    };
    #[cfg(not(target_arch = "wasm32"))]
    let visible = {
        // A static render has no clock. Show the requested resting state.
        let _ = delay_ms;
        interest().show()
    };
    rsx! {
        div {
            class: "ui-tooltip-root",
            onpointerenter: move |_| {
                let mut state = interest.write();
                state.hover = true;
                state.dismissed = false;
            },
            onpointerleave: move |_| interest.write().hover = false,
            onfocusin: move |_| {
                let mut state = interest.write();
                state.focus = true;
                state.dismissed = false;
            },
            onfocusout: move |_| interest.write().focus = false,
            Button { id: "{id}-trigger", label, icon, on_press, disabled, described_by: "{id}-tip" }
            if visible && !disabled {
                Hint { id, text, side, on_escape: move |_| interest.write().dismissed = true }
            } else {
                span { id: "{id}-tip", role: "tooltip", hidden: true, "{text}" }
            }
        }
    }
}

#[component]
fn Hint(id: String, text: String, side: Side, on_escape: EventHandler<()>) -> Element {
    let tip = format!("{id}-tip");
    let placement = use_position(&format!("{id}-trigger"), &tip, side, None);
    use_tooltip_escape(on_escape);
    rsx! { span { id: tip, role: "tooltip", class: "ui-floating ui-tooltip", ..placement, "{text}" } }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn escaped_tooltip_stays_closed_until_interest_returns() {
        let mut state = Interest::default();
        assert!(!state.show());
        state.hover = true;
        assert!(state.show());
        state.focus = true;
        state.hover = false;
        assert!(state.show());
        state.dismissed = true;
        assert!(!state.show());
    }

    #[test]
    fn named_non_modal_dialog_and_supplementary_tooltip() {
        let html = super::super::render(|| {
            rsx! {
                Popover { id: "details", label: "Details", title: "Runtime", initial_open:true, "Ready" }
                Popover { id: "hidden", label: "Logs", title: "Events", disabled:true, "Secret" }
                Tooltip { id: "copy", label: "Copy", text: "Copies the build ID", on_press: |_| {}, initial_open:true }
                Tooltip { id: "save", label: "Save", text: "Saves the draft", on_press: |_| {} }
            }
        });
        for cue in [
            "aria-haspopup=\"dialog\"",
            "aria-expanded=\"true\"",
            "aria-controls=\"details-panel\"",
            "role=\"dialog\"",
            "aria-labelledby=\"details-title\"",
            "id=\"details-title\"",
            "aria-expanded=\"false\"",
            "class=\"ui-floating ui-popover\"",
            "aria-describedby=\"copy-tip\"",
            "id=\"copy-tip\" role=\"tooltip\"",
            "class=\"ui-floating ui-tooltip\"",
            ">Copy<",
            "aria-describedby=\"save-tip\"",
            "id=\"save-tip\" role=\"tooltip\" hidden=true",
        ] {
            assert!(html.contains(cue), "{cue} missing from {html}");
        }
        assert!(!html.contains("aria-modal"));
        assert!(!html.contains("Secret"));
    }
}
