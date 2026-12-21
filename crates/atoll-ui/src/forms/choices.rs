//! Free-form tags and searchable selections share the same removable chips.
use crate::{
    Button, ButtonVariant, Choice, ControlSize, Field, Glyph, Icon, described_by, focus_id,
};
use dioxus::prelude::*;
use std::collections::HashSet;

mod multi;
pub use multi::*;

#[component]
fn Chips(
    id: String,
    items: Vec<Choice>,
    size: ControlSize,
    disabled: bool,
    on_remove: EventHandler<String>,
) -> Element {
    rsx! {
        if !items.is_empty() {
            ul { class: "ui-row ui-form-chips", aria_labelledby: "{id}-label",
                for item in items {
                    li { key: "{item.id}",
                        input { r#type: "hidden", name: "{id}", value: "{item.id}", disabled }
                        span { "{item.label}" }
                        Button {
                            label: "Remove {item.label}", icon: Glyph::Close, icon_only: true,
                            size, variant: ButtonVariant::Ghost, disabled: disabled || item.disabled,
                            on_press: {
                                let target = id.clone();
                                let key = item.id.clone();
                                move |_| {
                                    on_remove.call(key.clone());
                                    focus_id(&target);
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

fn owns_key(event: &KeyboardEvent) -> bool {
    event.default_action_enabled() && !event.is_composing() && event.modifiers().is_empty()
}

// Pasted batches are atomic. A failed validation leaves the whole draft available for correction.
fn append_tags(
    current: &[String],
    draft: &str,
    max_tags: Option<usize>,
    validate: impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>, String> {
    let mut keys: HashSet<_> = current.iter().map(|tag| tag.to_lowercase()).collect();
    let mut next = current.to_vec();
    for tag in draft.split(',').map(str::trim) {
        if tag.is_empty() {
            return Err("Enter a tag between separators.".into());
        }
        if let Some(max) = max_tags
            && next.len() >= max
        {
            return Err(format!("Tag limit reached ({max}). Remove a tag first."));
        }
        if !keys.insert(tag.to_lowercase()) {
            return Err(format!("“{tag}” is already in the list."));
        }
        if let Some(message) = validate(tag) {
            return Err(message);
        }
        next.push(tag.to_owned());
    }
    Ok(next)
}

/// A controlled list of tags. Enter, comma or Add commits a trimmed draft.
/// The validator returns a correction for each rejected tag. The caller validates
/// the committed list on submission and supplies any form-level error.
#[component]
pub fn TagInput(
    id: String,
    label: String,
    value: Vec<String>,
    on_change: EventHandler<Vec<String>>,
    max_tags: Option<usize>,
    validate: Option<Callback<String, Option<String>>>,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] disabled: bool,
    #[props(default)] loading: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut draft = use_signal(String::new);
    let mut correction = use_signal(|| None::<String>);
    let mut composing = use_signal(|| false);
    let blocked = disabled || loading;
    let error = correction().or(error);
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, true);
    let count = value.len();
    let items = value.iter().map(|tag| Choice::new(tag, tag)).collect();
    let last = value.last().cloned();
    let add_id = id.clone();
    let current = value.clone();
    let add = use_callback(move |text: String| {
        if blocked || text.trim().is_empty() {
            return;
        }
        match append_tags(&current, &text, max_tags, |tag| {
            validate.and_then(|check| check.call(tag.to_owned()))
        }) {
            Ok(next) => {
                draft.set(String::new());
                correction.set(None);
                on_change.call(next);
            }
            Err(message) => {
                draft.set(text);
                correction.set(Some(message));
            }
        }
    });
    let remove = use_callback(move |tag: String| {
        if !blocked {
            correction.set(None);
            let mut next = value.clone();
            next.retain(|other| other != &tag);
            on_change.call(next);
        }
    });
    rsx! {
        Field { id: id.clone(), label, size, required, hint, error, label_id: true,
            Chips { id: id.clone(), items, size, disabled: blocked, on_remove: remove }
            div { class: "ui-input-row",
                div { class: "ui-field-box",
                    input {
                        id: "{id}", r#type: "text", autocomplete: "off", placeholder: "New tag",
                        disabled: blocked, value: draft(), aria_busy: loading.then_some("true"),
                        aria_required: required.then_some("true"), aria_describedby: description,
                        aria_invalid: invalid.then_some("true"),
                        oncompositionstart: move |_| composing.set(true),
                        oncompositionend: move |_| composing.set(false),
                        oninput: move |event| {
                            let text = event.value();
                            correction.set(None);
                            if !composing() && let Some(batch) = text.strip_suffix(',') {
                                // Some touch keyboards only send an input event.
                                draft.set(String::new());
                                add.call(batch.to_owned());
                            } else {
                                draft.set(text);
                            }
                        },
                        onkeydown: move |event| {
                            if blocked || !owns_key(&event) { return; }
                            match event.key() {
                                Key::Enter => add.call(draft()),
                                Key::Character(c) if c == "," => add.call(draft()),
                                Key::Backspace if draft().is_empty() && !event.is_auto_repeating() => {
                                    if let Some(tag) = &last { remove.call(tag.clone()); }
                                }
                                _ => return,
                            }
                            event.prevent_default();
                            event.stop_propagation();
                        },
                    }
                }
                Button {
                    label: "Add", size, disabled: blocked || draft().trim().is_empty(),
                    on_press: move |_| {
                        add.call(draft());
                        focus_id(&add_id);
                    },
                }
            }
            span { id: "{id}-unit", class: "ui-caption", role: "status",
                if loading { "Loading tags" }
                else if let Some(max) = max_tags { "{count} / {max} tags" }
                else { "{count} tags" }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-form-chips { margin:0; padding:0; list-style:none }
.ui-form-chips li {
    display:inline-flex; align-items:center; gap:var(--space-1); padding-inline-start:var(--space-2);
    background:var(--selected); color:var(--accent); border:var(--stroke-hairline) solid var(--border);
}
.ui-form-chips li > span { overflow-wrap:anywhere }
.ui-form-chips li > .ui-btn { flex:none; color:inherit }
.ui-form-chips li:has(:disabled) { color:var(--muted); background:var(--canvas) }
.ui-form-listbox {
    padding:var(--space-1); margin:0; list-style:none; overflow:auto; position:relative; max-block-size:15rem;
    background:var(--surface); border:var(--stroke-hairline) solid var(--edge);
}
.ui-form-listbox:empty { display:none }
.ui-form-listbox li {
    display:flex; align-items:center; gap:var(--space-2); padding:var(--space-1) var(--space-2);
    min-block-size:var(--control-height); scroll-margin-block:var(--space-1);
    cursor:pointer; position:relative;
}
.ui-form-listbox [aria-selected=true] { background:var(--selected); color:var(--accent) }
.ui-form-listbox [role=option]:not([aria-disabled]):hover { background:var(--raised) }
.ui-form-listbox [role=option]:not([aria-disabled]):active { background:var(--action-pressed); color:var(--on-action) }
.ui-form-listbox [role=option]:focus-visible { z-index:1 }
.ui-form-listbox [aria-disabled] { color:var(--muted); background:var(--canvas) }
.ui-form-tick {
    flex:none; display:grid; place-items:center; inline-size:1.25rem; block-size:1.25rem;
    background:var(--canvas); border:var(--stroke-hairline) solid var(--edge);
}
.ui-form-listbox [aria-selected=true] .ui-form-tick { color:var(--accent); border-color:currentColor }
.ui-form-listbox li > .ui-icon { margin-inline-start:auto }
.ui-preview-hover .ui-form-listbox [tabindex="0"] { background:var(--raised) }
.ui-preview-press .ui-form-listbox [tabindex="0"] { background:var(--action-pressed); color:var(--on-action) }
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn ChoiceExamples() -> Element {
    use crate::FormSection;
    use ControlSize::{Large, Medium, Small};
    rsx! {
        FormSection {
            id: "forms-choice-examples", title: "Tags and groups",
            description: "Press Enter or comma to add a tag. Filter the list, then use the arrow keys and Space to select groups.",
            for (state, size, class) in [
                ("Small", Small, ""), ("Default", Medium, ""), ("Large", Large, ""),
                ("Hover", Medium, "ui-preview-hover"), ("Focus", Medium, "ui-preview-focus"),
                ("Pressed", Medium, "ui-preview-press"), ("Disabled", Medium, ""),
                ("Loading", Medium, ""), ("Empty", Medium, ""), ("Error", Medium, ""),
            ] {
                {
                    let disabled = state == "Disabled";
                    let loading = state == "Loading";
                    let empty = state == "Empty";
                    let error = state == "Error";
                    let show_values = !error && !empty && !loading;
                    let mut build = Choice::new("build", "Build");
                    build.disabled = true;
                    rsx! {
                        div { key: "{state}", class: "ui-stack {class}",
                            h4 { "{state}" }
                            TagInput {
                                id: "forms-tags-{state}", label: "Map tags", size, disabled, loading,
                                value: if show_values { vec!["harbor".into(), "spawn".into()] } else { vec![] },
                                max_tags: 4, required: error, on_change: |_| {},
                                hint: (state == "Default").then(|| "Use short names for the map browser.".to_owned()),
                                validate: |tag: String| (tag.chars().count() > 24).then(|| "Use 24 characters or fewer.".to_owned()),
                                error: error.then(|| "Add at least one map tag.".to_owned()),
                            }
                            MultiSelect {
                                id: "forms-groups-{state}", label: "Server groups", size, disabled, loading,
                                value: if show_values { vec!["lobby".into()] } else { vec![] },
                                options: if empty || loading { vec![] } else { vec![
                                    Choice::new("lobby", "Lobby"), Choice::new("games", "Minigames"), build,
                                ] },
                                required: error, on_change: |_| {},
                                error: error.then(|| "Choose a group to receive this map.".to_owned()),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
