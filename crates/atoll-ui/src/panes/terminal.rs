use super::*;
use crate::ButtonVariant;

fn follow_end(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(view) = element(_id) {
        view.set_scroll_top(view.scroll_height());
    }
}

pub(super) fn follow_actions(
    paused: bool,
    mut on_pause: impl FnMut(()) + 'static,
    mut on_jump: impl FnMut(()) + 'static,
) -> [ToolbarAction; 2] {
    [
        ToolbarAction::new(
            "Pause",
            if paused { Secondary } else { Primary },
            move || on_pause(()),
        )
        .icon_only(Glyph::Pause)
        .pressed(paused),
        ToolbarAction::new(
            "Follow",
            if paused { Primary } else { Secondary },
            move || on_jump(()),
        )
        .icon_only(Glyph::Play)
        .pressed(!paused),
    ]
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
                Toolbar { label: "{label} updates", actions: vec![
                    ToolbarAction::new("Announce count", Secondary, move || announcement.set(format!("{incoming} new records")))
                        .variant(ButtonVariant::Quiet),
                    ToolbarAction::new("Jump to latest", Primary, {
                        let id = id.clone();
                        move || {
                            crate::focus_id(&id);
                            announcement.set(String::new());
                            on_jump.call(());
                        }
                    }).icon(Glyph::ArrowDown).variant(ButtonVariant::Primary),
                ],
                    span { class: "ui-pane-meta", "Paused · {incoming} new" }
                }
                span { class: "ui-sr-only", role: "status", "{announcement}" }
            }
        }
    }
}
