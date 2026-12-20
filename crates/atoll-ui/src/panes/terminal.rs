use super::*;
use crate::ButtonVariant;

fn follow_end(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(view) = element(_id) {
        view.set_scroll_top(view.scroll_height());
    }
}

#[component]
pub(super) fn FollowControls(
    paused: bool,
    on_pause: EventHandler<()>,
    on_jump: EventHandler<()>,
) -> Element {
    rsx! {
        Button { label: "Pause", icon: Glyph::Pause, size: ControlSize::Small,
            pressed: paused, on_press: on_pause }
        Button { label: "Follow", icon: Glyph::Play, size: ControlSize::Small,
            pressed: !paused, on_press: on_jump }
    }
}

/// Keep controls and the pending count outside the live region. Resizing a
/// split or wrapping a line can change the bottom without a new record.
#[component]
pub(super) fn Terminal(
    id: String,
    label: String,
    paused: bool,
    wrap: bool,
    incoming: u64,
    on_pause: EventHandler<()>,
    on_jump: EventHandler<()>,
    children: Element,
) -> Element {
    let mut previous_top = use_signal(|| 0.0f64);
    let mut announcement = use_signal(String::new);
    use_effect(use_reactive((&id, &paused), |(id, paused)| {
        if !paused {
            follow_end(&id);
        }
    }));
    let resize = {
        let id = id.clone();
        move |_| {
            if !paused {
                follow_end(&id);
            }
        }
    };
    rsx! {
        div {
            id: "{id}", class: "ui-pane-body ui-terminal", tabindex: "0", role: "log",
            aria_label: "{label}", aria_live: if paused { "off" } else { "polite" },
            aria_relevant: "additions", aria_atomic: "false", "data-wrap": "{wrap}",
            onselectstart: move |_| if !paused { on_pause.call(()); },
            onresize: resize.clone(),
            onscroll: move |event| {
                let top = event.scroll_top();
                let bottom = top + f64::from(event.client_height());
                if !paused && top < *previous_top.peek() && bottom + 1.0 < f64::from(event.scroll_height()) {
                    on_pause.call(());
                }
                previous_top.set(top);
            },
            div { class: "ui-terminal-content", "data-theme": "dark", onresize: resize, {children} }
        }
        if paused {
            div { class: "ui-pane-foot ui-pane-jump",
                span { class: "ui-pane-meta", "Paused · {incoming} new" }
                Button { label: "Announce count", size: ControlSize::Small, variant: ButtonVariant::Quiet,
                    on_press: move |_| announcement.set(format!("{incoming} new records")) }
                span { class: "ui-sr-only", role: "status", "{announcement}" }
                Button { label: "Jump to latest", icon: Glyph::ArrowDown,
                    variant: ButtonVariant::Primary, size: ControlSize::Small,
                    on_press: { let id = id.clone(); move |_| {
                        crate::focus_id(&id);
                        announcement.set(String::new());
                        on_jump.call(());
                    } }
                }
            }
        }
    }
}
