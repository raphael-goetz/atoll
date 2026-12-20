use super::*;

/// A binary setting that takes effect immediately. The label stays the same
/// in both positions, and Space toggles the underlying native checkbox.
#[component]
pub fn Switch(
    id: String,
    label: String,
    checked: bool,
    on_toggle: EventHandler<bool>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] required: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    rsx! {
        CheckField {
            id, label, checked, on_toggle, size, disabled, required, hint, error,
            switch: true, indeterminate: false,
        }
    }
}

/// A form checkbox. An indeterminate value represents a partial selection,
/// submits no value and becomes checked on the next activation. The owner
/// updates both `checked` and `indeterminate` after receiving `on_toggle`.
#[component]
pub fn Checkbox(
    id: String,
    label: String,
    checked: bool,
    on_toggle: EventHandler<bool>,
    #[props(default)] indeterminate: bool,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] required: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    rsx! {
        CheckField {
            id, label, checked, on_toggle, size, disabled, required, hint, error,
            switch: false, indeterminate,
        }
    }
}

#[component]
fn CheckField(
    id: String,
    label: String,
    checked: bool,
    on_toggle: EventHandler<bool>,
    switch: bool,
    indeterminate: bool,
    size: ControlSize,
    disabled: bool,
    required: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    // The browser exposes mixed state as a property only. The matching ARIA
    // attribute also lets a static preview draw the dash before mounting.
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive((&id, &indeterminate), |(id, mixed)| {
        use wasm_bindgen::JsCast;
        if let Some(input) =
            element(&id).and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok())
        {
            input.set_indeterminate(mixed);
        }
    }));
    let invalid = error.is_some();
    let description = fields::described_by(&id, hint.is_some(), invalid, false);
    let state = match (indeterminate, checked) {
        (true, _) => "mixed",
        (false, true) => "true",
        (false, false) => "false",
    };
    rsx! {
        Field { id: id.clone(), label, size, required, hint, error, inline: true,
            input {
                id: "{id}", name: "{id}", class: "ui-check", r#type: "checkbox",
                role: switch.then_some("switch"), checked: checked && !indeterminate,
                required, disabled, aria_checked: state,
                aria_invalid: invalid.then_some("true"), aria_describedby: description,
                onchange: move |event| {
                    if !disabled { on_toggle.call(event.checked()); }
                },
            }
        }
    }
}

/// A single choice from a short list. Use a unique group ID as the common
/// form name so the browser manages Space, arrow keys and the group tab stop.
#[component]
pub fn RadioGroup(
    id: String,
    label: String,
    options: Vec<Choice>,
    value: String,
    on_select: EventHandler<String>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] required: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let invalid = error.is_some();
    let description = fields::described_by(&id, hint.is_some(), invalid, false);
    rsx! {
        Field { id: id.clone(), label, size, required, hint, error, group: true,
            if options.is_empty() {
                span { class: "ui-field-help", role: "status", "No options available." }
            } else {
                div {
                    class: "ui-radio-group", id: "{id}", role: "radiogroup",
                    aria_labelledby: "{id}-label", aria_describedby: description.clone(),
                    aria_invalid: invalid.then_some("true"), aria_required: required.then_some("true"),
                    aria_disabled: disabled.then_some("true"),
                    for option in &options {
                        label {
                            key: "{option.id}", class: "ui-radio-choice", r#for: "{id}-option-{option.id}",
                            input {
                                class: "ui-check", id: "{id}-option-{option.id}", r#type: "radio",
                                name: "{id}", value: "{option.id}", checked: option.id == value,
                                required, disabled: disabled || option.disabled,
                                aria_checked: "{option.id == value}", aria_invalid: invalid.then_some("true"),
                                aria_describedby: description.clone(),
                                onchange: {
                                    let unavailable = disabled || option.disabled;
                                    move |event| {
                                        if !unavailable { on_select.call(event.value()); }
                                    }
                                },
                            }
                            "{option.label}"
                        }
                    }
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-radio-group { display:grid; gap:var(--space-2) }
.ui-field .ui-radio-choice {
    display:flex; align-items:center; gap:var(--space-2); cursor:pointer;
    font:var(--type-body); letter-spacing:var(--tracking-body); text-transform:none;
}
.ui-radio-choice:has(:disabled) { color:var(--muted); cursor:default }
/* Keep the whole native input clickable, independently of the visible mark. */
:is(.ui-field,.ui-row-selector) input.ui-check {
    --check-box:20px; --check-fill:var(--canvas); --check-edge:var(--edge); --check-ink:var(--text);
    appearance:none; display:inline-grid; place-items:center; flex:none;
    margin:0; padding:0; cursor:pointer; border:0; background:transparent;
    inline-size:var(--control-height); block-size:var(--control-height);
}
.ui-field input.ui-check[role=switch] { inline-size:max(var(--control-height),var(--space-10)) }
.ui-check::before, .ui-check::after { content:""; grid-area:1 / 1; pointer-events:none }
.ui-check::before {
    inline-size:var(--check-box); block-size:var(--check-box); background:var(--check-fill);
    border:var(--stroke-strong) solid var(--check-edge);
    transition:border-color var(--motion-base) var(--ease-standard);
}
.ui-check::after { background:var(--check-ink) }
.ui-check:not([role=switch],:checked,[aria-checked=mixed])::after { display:none }
:is(.ui-field,.ui-row-selector) .ui-check:is(:checked,[aria-checked=mixed]) {
    --check-fill:var(--action); --check-edge:var(--action-edge); --check-ink:var(--on-action);
}
.ui-check[type=checkbox]:not([role=switch]):checked::after {
    inline-size:12px; block-size:7px; background:transparent;
    border:solid var(--check-ink); border-width:0 0 var(--stroke-strong) var(--stroke-strong); transform:translateY(-1px) rotate(-45deg);
}
.ui-check[aria-checked=mixed]::after { inline-size:12px; block-size:4px }
.ui-check[role=switch]::before { inline-size:var(--space-10); block-size:22px }
.ui-check[role=switch]::after {
    inline-size:12px; block-size:12px; margin-inline:0 18px;
    transition:margin-inline var(--motion-base) var(--ease-standard);
}
.ui-check[role=switch]:checked::after { margin-inline:18px 0 }
.ui-check[type=radio]::before, .ui-check[type=radio]::after { border-radius:var(--radius-pill) }
.ui-check[type=radio]::after { inline-size:10px; block-size:10px }
.ui-check:enabled:is(:hover,.ui-preview-hover *), .ui-radio-choice:hover .ui-check:enabled {
    --check-edge:var(--edge-strong,var(--text));
}
.ui-check:enabled:is(:active,.ui-preview-press *) { --check-edge:var(--focus); --check-fill:var(--selected); --check-ink:var(--accent) }
.ui-check:enabled:is(:focus-visible,.ui-preview-focus *) {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
.ui-field input.ui-check[aria-invalid=true] { --check-edge:var(--danger) }
:is(.ui-field,.ui-row-selector) input.ui-check:disabled {
    --check-fill:var(--canvas); --check-edge:var(--border); --check-ink:var(--muted); cursor:default;
}
@media (forced-colors:active) {
    :is(.ui-field,.ui-row-selector) input.ui-check::before, :is(.ui-field,.ui-row-selector) input.ui-check::after {
        forced-color-adjust:none; --check-fill:Canvas; --check-ink:CanvasText; --check-edge:CanvasText;
    }
    :is(.ui-field,.ui-row-selector) input.ui-check:disabled::before, :is(.ui-field,.ui-row-selector) input.ui-check:disabled::after {
        --check-ink:GrayText; --check-edge:GrayText;
    }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn switch_exposes_a_stable_label_and_a_binary_state() {
        let html = render(|| {
            rsx! {
                Switch { id: "stream", label: "Live updates", checked: true, on_toggle: |_| {},
                    hint: "Pause before reading older messages." }
                Switch { id: "sync", label: "Sync", checked: false, disabled: true, on_toggle: |_| {} }
            }
        });
        assert_eq!(html.matches("role=\"switch\"").count(), 2);
        assert!(html.contains("for=\"stream\""));
        assert!(html.contains("aria-describedby=\"stream-hint\""));
        assert!(html.contains("aria-checked=\"true\""));
        assert!(html.contains("aria-checked=\"false\""));
        assert!(html.contains("disabled"));
    }

    #[test]
    fn partial_selection_does_not_submit_as_checked() {
        let html = render(|| {
            rsx! {
                Checkbox { id: "all", label: "All maps", checked: true, indeterminate: true, required: true,
                    hint: "Includes archived maps.", error: "Select every map.", on_toggle: |_| {} }
            }
        });
        assert!(html.contains("type=\"checkbox\""));
        assert!(html.contains("aria-checked=\"mixed\""));
        assert!(!html.contains(" checked"));
        assert!(html.contains("for=\"all\""));
        assert!(html.contains("required"));
        assert!(html.contains("aria-invalid=\"true\""));
        assert!(html.contains("aria-describedby=\"all-hint all-error\""));
    }

    #[test]
    fn native_radios_share_a_form_name_and_have_individual_labels() {
        let html = render(|| {
            let mut options = vec![Choice::new("one", "First"), Choice::new("two", "Second")];
            options[1].disabled = true;
            rsx! {
                RadioGroup { id: "mode", label: "Mode", options, value: "one", required: true,
                    error: "Choose an available mode.", on_select: |_| {} }
            }
        });
        assert!(html.contains("role=\"radiogroup\""));
        assert!(html.contains("aria-labelledby=\"mode-label\""));
        assert!(html.contains("id=\"mode-label\""));
        assert!(html.contains("aria-required=\"true\""));
        assert!(html.contains("aria-describedby=\"mode-error\""));
        assert!(html.contains("aria-invalid=\"true\""));
        assert_eq!(html.matches("name=\"mode\"").count(), 2);
        assert_eq!(html.matches("type=\"radio\"").count(), 2);
        assert_eq!(html.matches("aria-checked=\"true\"").count(), 1);
        assert!(html.contains("aria-checked=\"false\""));
        assert!(html.contains("disabled"));
        for key in ["one", "two"] {
            assert!(html.contains(&format!("id=\"mode-option-{key}\"")));
            assert!(html.contains(&format!("for=\"mode-option-{key}\"")));
        }
    }
}
