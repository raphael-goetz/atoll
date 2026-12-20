use super::*;

/// Native input mode. Only `Multiline` creates a textarea.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextKind {
    /// Plain text.
    #[default]
    Text,
    /// Search field.
    Search,
    /// Masked value. The caller must not include secrets in server-rendered markup.
    Password,
    /// Numeric quantity.
    Number,
    /// Four initial rows, resizable vertically.
    Multiline,
}

impl TextKind {
    fn input_type(self) -> &'static str {
        match self {
            Self::Text | Self::Multiline => "text",
            Self::Search => "search",
            Self::Password => "password",
            Self::Number => "number",
        }
    }
}

/// Focus the first invalid native or custom field after a form owner has rendered
/// submission errors. Call in an effect keyed by the failed submission attempt.
#[cfg(target_arch = "wasm32")]
pub fn focus_first_invalid(form_id: &str) -> Result<(), wasm_bindgen::JsValue> {
    use wasm_bindgen::JsCast;
    if let Some(form) = element(form_id)
        && let Some(field) = form.query_selector(
            ":is(input,textarea,select):not(:disabled):is([aria-invalid=true],:invalid)",
        )?
        && let Some(field) = field.dyn_ref::<web_sys::HtmlElement>()
    {
        field.focus()?;
    }
    Ok(())
}

pub(super) fn described_by(id: &str, hint: bool, error: bool, unit: bool) -> Option<String> {
    let ids = [(hint, "hint"), (error, "error"), (unit, "unit")]
        .into_iter()
        .filter(|(visible, _)| *visible)
        .map(|(_, suffix)| format!("{id}-{suffix}"))
        .collect::<Vec<_>>();
    (!ids.is_empty()).then(|| ids.join(" "))
}

#[component]
pub(super) fn FieldHelp(id: String, hint: Option<String>, error: Option<String>) -> Element {
    rsx! {
        if let Some(hint) = hint {
            span { class: "ui-field-help", id: "{id}-hint", "{hint}" }
        }
        if let Some(error) = error {
            span { class: "ui-field-error", id: "{id}-error", role: "alert", "{error}" }
        }
    }
}

/// A labeled controlled input with persistent hints and corrections. The owner
/// validates the draft on submission and passes the result as `error`. The control
/// also requests validation on blur, native invalid events and subsequent edits.
#[component]
pub fn TextField(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    on_validate: Option<EventHandler<String>>,
    #[props(default)] kind: TextKind,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] read_only: bool,
    #[props(default)] disabled: bool,
    #[props(default)] clearable: bool,
    #[props(default)] autofocus: bool,
    hint: Option<String>,
    error: Option<String>,
    placeholder: Option<String>,
    autocomplete: Option<String>,
    unit: Option<String>,
    icon: Option<Glyph>,
) -> Element {
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, unit.is_some());
    let leading = if read_only { Some(Glyph::Lock) } else { icon };
    let editable = !disabled && !read_only;
    let mut touched = use_signal(|| false);
    let edit = move |text: String| {
        if editable {
            on_edit.call(text.clone());
            if (touched() || invalid)
                && let Some(validate) = on_validate
            {
                validate.call(text);
            }
        }
    };
    let validate = {
        let current = value.clone();
        move || {
            if editable {
                touched.set(true);
                if let Some(validate) = on_validate {
                    validate.call(current.clone());
                }
            }
        }
    };
    let mut on_blur = validate.clone();
    let mut on_invalid = validate;
    let clear_id = id.clone();
    rsx! {
        div { class: "ui-field", "data-size": size.token(),
            label { r#for: "{id}",
                "{label}"
                if required { " (required)" }
                if read_only {
                    " · Read only"
                    if kind == TextKind::Multiline { Icon { glyph: Glyph::Lock } }
                }
            }
            div { class: "ui-input-row",
                if kind == TextKind::Multiline {
                    textarea {
                        id: "{id}", name: "{id}", rows: "4", value: "{value}",
                        required, readonly: read_only, disabled, autofocus, placeholder, autocomplete,
                        aria_invalid: invalid.then_some("true"), aria_describedby: description,
                        oninput: move |event| edit(event.value()),
                        onblur: move |_| on_blur(),
                        oninvalid: move |_| on_invalid(),
                        // Static HTML reads a textarea's initial value from its contents.
                        if !cfg!(target_arch = "wasm32") { "{value}" }
                    }
                } else {
                    div { class: "ui-field-box", "data-leading": leading.is_some().then_some("true"),
                        if let Some(glyph) = leading { Icon { glyph } }
                        input {
                            id: "{id}", name: "{id}", r#type: kind.input_type(), value: "{value}",
                            required, readonly: read_only, disabled, autofocus, placeholder, autocomplete,
                            aria_invalid: invalid.then_some("true"), aria_describedby: description,
                            oninput: move |event| edit(event.value()),
                            onblur: move |_| on_blur(),
                            oninvalid: move |_| on_invalid(),
                        }
                    }
                }
                if let Some(unit) = unit {
                    span { class: "ui-field-unit", id: "{id}-unit", "{unit}" }
                }
                if clearable && editable && !value.is_empty() {
                    Button {
                        label: "Clear {label}", icon_only: true, icon: Glyph::Close,
                        size, variant: ButtonVariant::Quiet,
                        on_press: move |_| {
                            edit(String::new());
                            focus(&clear_id);
                        },
                    }
                }
            }
            FieldHelp { id: id.clone(), hint, error: error.clone() }
        }
    }
}

/// Short, flat choice list. Native keyboard navigation, validation and form submission.
#[component]
pub fn Select(
    id: String,
    label: String,
    value: String,
    options: Vec<Choice>,
    on_select: EventHandler<String>,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] disabled: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let description = described_by(&id, hint.is_some(), error.is_some(), false);
    rsx! {
        div { class: "ui-field", "data-size": size.token(),
            label { r#for: "{id}", "{label}" if required { " (required)" } }
            div { class: "ui-field-box", "data-trailing": "true",
                select {
                    id: "{id}", name: "{id}", value: "{value}", required, disabled,
                    aria_invalid: error.is_some().then_some("true"), aria_describedby: description,
                    onchange: move |event| {
                        if !disabled { on_select.call(event.value()); }
                    },
                    for option in options {
                        option {
                            key: "{option.id}", value: "{option.id}", selected: option.id == value,
                            disabled: option.disabled, "{option.label}"
                        }
                    }
                }
                Icon { glyph: Glyph::ChevronDown }
            }
            FieldHelp { id: id.clone(), hint, error: error.clone() }
        }
    }
}
