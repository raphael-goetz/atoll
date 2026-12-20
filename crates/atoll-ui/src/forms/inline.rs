use crate::{Button, ButtonVariant, ControlSize, Field, Glyph, described_by, focus_id};
use dioxus::prelude::*;

/// Edit a short value in place. The owner returns the confirmed `value`, sets
/// `pending` during a save and passes an `error` on failure. The original draft
/// survives a failed save. Clear any server correction in `on_cancel`.
#[component]
pub fn InlineEdit(
    id: String,
    label: String,
    value: String,
    on_save: EventHandler<String>,
    on_cancel: Option<EventHandler<()>>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] pending: bool,
    #[props(default)] initial_editing: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let invalid = error.is_some();
    let mut draft = use_signal(|| (initial_editing || pending || invalid).then(|| value.clone()));
    let mut submitted = use_signal(|| pending);
    let editing = draft.read().is_some();
    let busy = pending || submitted();
    let blocked = disabled || busy;
    let description = described_by(&id, hint.is_some(), invalid, false);

    // Check the owner's response after it has rendered. A synchronous save
    // may never enter the pending state.
    let target = id.clone();
    use_effect(use_reactive(
        (&pending, &invalid),
        move |(pending, invalid)| {
            if submitted() && !pending {
                submitted.set(false);
                if invalid {
                    focus_id(&target);
                } else {
                    draft.set(None);
                }
            }
        },
    ));
    let mut previous = use_signal(|| editing);
    use_effect(use_reactive((&editing, &id), move |(editing, id)| {
        if *previous.peek() != editing {
            previous.set(editing);
            focus_id(&id);
        }
    }));
    let mut save = move || {
        if !blocked
            && !submitted()
            && let Some(text) = draft()
        {
            submitted.set(true);
            on_save.call(text);
        }
    };
    let mut cancel = move || {
        if !blocked {
            draft.set(None);
            if let Some(handler) = on_cancel {
                handler.call(());
            }
        }
    };
    rsx! {
        Field { id: id.clone(), label: label.clone(), size, hint, error,
            if let Some(text) = draft() {
                div {
                    class: "ui-inline-edit", aria_busy: busy.then_some("true"),
                    onkeydown: move |event| {
                        if event.is_composing() || !event.default_action_enabled() || !event.modifiers().is_empty() {
                            return;
                        }
                        if !blocked && event.key() == Key::Escape {
                            event.stop_propagation();
                            event.prevent_default();
                            cancel();
                        }
                    },
                    div { class: "ui-field-box",
                        input {
                            id: "{id}", r#type: "text", value: "{text}", disabled, readonly: busy,
                            aria_invalid: invalid.then_some("true"), aria_describedby: description,
                            oninput: move |event| if !blocked { draft.set(Some(event.value())); },
                            onkeydown: move |event| {
                                if event.default_action_enabled() && !event.is_composing()
                                    && event.modifiers().is_empty() && event.key() == Key::Enter {
                                    event.prevent_default();
                                    event.stop_propagation();
                                    if !event.is_auto_repeating() { save(); }
                                }
                            }
                        }
                    }
                    div { class: "ui-row",
                        Button {
                            label: "Save", variant: ButtonVariant::Primary, icon: Glyph::Check,
                            size, disabled, pending: busy.then(|| "Saving".to_owned()), on_press: move |_| save(),
                        }
                        Button { label: "Cancel", size, disabled: blocked, on_press: move |_| cancel() }
                    }
                }
            } else {
                button {
                    class: "ui-edit-value", id: "{id}", r#type: "button", disabled,
                    aria_describedby: description,
                    aria_label: if value.is_empty() { "Edit {label}, no value" } else { "Edit {label}, {value}" },
                    onclick: move |_| if !disabled { draft.set(Some(value.clone())); },
                    span {
                        if value.is_empty() { "Not set" } else { "{value}" }
                    }
                    span { class: "ui-caption", "Edit" }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-inline-edit { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2) }
.ui-inline-edit > .ui-field-box { flex:1 1 10rem }
.ui-edit-value {
    display:flex; align-items:center; justify-content:space-between; gap:var(--space-3);
    text-align:start; white-space:normal; overflow-wrap:anywhere; text-transform:none;
    padding:var(--space-1) var(--control-padding); min-block-size:var(--control-height);
    border:var(--stroke-hairline) solid var(--border); background:var(--canvas-band);
    font:var(--type-body); letter-spacing:var(--tracking-body);
}
.ui-edit-value .ui-caption { flex:none; color:var(--accent); text-decoration:underline; text-underline-offset:3px }
.ui-edit-value:disabled .ui-caption { color:var(--muted); text-decoration:none }
.ui-edit-value:enabled:is(:hover,.ui-preview-hover *) { border-color:var(--edge-strong); background:var(--raised) }
.ui-edit-value:enabled:is(:active,.ui-preview-press *) { background:var(--selected); border-color:var(--accent) }
.ui-preview-focus .ui-edit-value { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::forms::render;

    #[test]
    fn inline_editor_keeps_a_single_label_target_and_describes_failures() {
        let html = render(|| {
            rsx! {
                InlineEdit { id: "display-name", label: "Map", value: "Pier", on_save: |_| {} }
                InlineEdit { id: "saving", label: "Title", value: "Deep water", pending: true, on_save: |_| {} }
                InlineEdit { id: "retry", label: "Dock", value: "East", hint: "Keep it short.", error: "Already in use.", on_save: |_| {} }
            }
        });
        assert!(html.contains("aria-label=\"Edit Map, Pier\""));
        assert!(html.contains("aria-busy=\"true\""));
        assert!(html.contains("readonly"));
        assert!(html.contains("aria-describedby=\"retry-hint retry-error\""));
        assert!(html.contains("aria-invalid=\"true\""));
        for id in ["retry", "saving", "display-name"] {
            assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1);
            assert!(html.contains(&format!("for=\"{id}\"")));
        }
    }
}
