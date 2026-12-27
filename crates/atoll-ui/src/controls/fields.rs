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

/// IDs of the visible hint, error and unit for a custom control inside [`Field`].
pub fn described_by(id: &str, hint: bool, error: bool, unit: bool) -> Option<String> {
    let ids = [(hint, "hint"), (error, "error"), (unit, "unit")]
        .into_iter()
        .filter(|(visible, _)| *visible)
        .map(|(_, suffix)| format!("{id}-{suffix}"))
        .collect::<Vec<_>>();
    (!ids.is_empty()).then(|| ids.join(" "))
}

/// Shared label, required marker, help and correction. Give the input the same
/// `id`, apply its native required state and set `aria-describedby` with [`described_by`].
/// For a group use `aria-labelledby="{id}-label"` on the group instead of a label target.
#[component]
pub fn Field(
    id: String,
    label: String,
    children: Element,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] read_only: bool,
    #[props(default)] inline: bool,
    #[props(default)] group: bool,
    #[props(default)] label_id: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let caption = rsx! {
        "{label}"
        if required { " (required)" }
        if read_only { " · Read only" }
    };
    rsx! {
        div { class: "ui-field", "data-size": size.token(),
            if inline {
                div { class: "ui-field-inline",
                    {children}
                    label { r#for: "{id}", {caption} }
                }
            } else {
                if group {
                    span { class: "ui-field-label", id: "{id}-label", {caption} }
                } else {
                    label { r#for: "{id}", id: label_id.then(|| format!("{id}-label")), {caption} }
                }
                {children}
            }
            if let Some(hint) = hint {
                span { class: "ui-field-help", id: "{id}-hint", "{hint}" }
            }
            if let Some(error) = error {
                span { class: "ui-field-error", id: "{id}-error", role: "alert", "{error}" }
            }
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
    #[props(default)] revealable: bool,
    #[props(default)] autofocus: bool,
    #[props(default)] autosize: bool,
    #[props(default)] counter: bool,
    #[props(default = 4)] rows: u16,
    max_length: Option<usize>,
    hint: Option<String>,
    error: Option<String>,
    placeholder: Option<String>,
    autocomplete: Option<String>,
    unit: Option<String>,
    icon: Option<Glyph>,
) -> Element {
    let invalid = error.is_some();
    let mut description = described_by(&id, hint.is_some(), invalid, unit.is_some());
    let multiline = kind == TextKind::Multiline;
    if counter && multiline {
        let count = format!("{id}-count");
        description =
            Some(description.map_or_else(|| count.clone(), |ids| format!("{ids} {count}")));
    }
    let mut revealed = use_signal(|| false);
    let password = kind == TextKind::Password;
    let visible = password && revealable && !disabled && revealed();
    let input_type = if visible { "text" } else { kind.input_type() };
    // Never serialize a caller's secret into an HTML document.
    let displayed = if password && !cfg!(target_arch = "wasm32") {
        ""
    } else {
        &value
    };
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
        Field { id: id.clone(), label: label.clone(), size, required, read_only, hint, error, label_id: password && revealable,
            div { class: "ui-input-row",
                if multiline {
                    div { class: "ui-text-area", "data-mirror": autosize.then_some(value.as_str()),
                        textarea {
                            id: "{id}", name: "{id}", rows: "{rows.max(1)}", value: "{value}",
                            maxlength: max_length.map(|limit| limit.to_string()),
                            required, readonly: read_only, disabled, autofocus, placeholder, autocomplete,
                            aria_invalid: invalid.then_some("true"), aria_describedby: description,
                            oninput: move |event| edit(event.value()),
                            onblur: move |_| on_blur(),
                            oninvalid: move |_| on_invalid(),
                            // Static HTML reads a textarea's initial value from its contents.
                            if !cfg!(target_arch = "wasm32") { "{value}" }
                        }
                    }
                } else {
                    div { class: "ui-field-box", "data-leading": leading.is_some().then_some("true"),
                        if let Some(glyph) = leading { Icon { glyph } }
                        input {
                            id: "{id}", name: "{id}", r#type: input_type, value: "{displayed}",
                            maxlength: max_length.map(|limit| limit.to_string()),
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
                if password && revealable {
                    Button {
                        label: if visible { "Hide" } else { "Show" },
                        size, disabled, controls: id.clone(), described_by: "{id}-label", variant: ButtonVariant::Secondary,
                        on_press: move |_| revealed.toggle(),
                    }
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
            if multiline && counter {
                span { class: "ui-field-count", id: "{id}-count",
                    "{value.encode_utf16().count()}"
                    if let Some(limit) = max_length { " / {limit}" }
                    " characters"
                }
            }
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
    crate::preferences::use_filter(&id, &value, &options, on_select);
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, false);
    rsx! {
        Field { id: id.clone(), label, size, required, hint, error,
            div { class: "ui-field-box", "data-trailing": "true",
                select {
                    id: "{id}", name: "{id}", value: "{value}", required, disabled,
                    aria_invalid: invalid.then_some("true"), aria_describedby: description,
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
        }
    }
}

/// Search input with a named clear action. Clearing restores focus to the query.
#[component]
pub fn SearchField(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    on_validate: Option<EventHandler<String>>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] read_only: bool,
    #[props(default)] required: bool,
    #[props(default)] autofocus: bool,
    hint: Option<String>,
    error: Option<String>,
    placeholder: Option<String>,
) -> Element {
    rsx! {
        TextField { id, label, value, on_edit, on_validate, size, disabled, read_only, required,
            autofocus, hint, error, placeholder, kind: TextKind::Search, icon: Glyph::Search, clearable: true }
    }
}

/// Masked input with an explicit reveal action. Set the autocomplete purpose
/// for the form, for example `current-password` or `new-password`.
#[component]
pub fn PasswordField(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    on_validate: Option<EventHandler<String>>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] read_only: bool,
    #[props(default)] required: bool,
    #[props(default)] autofocus: bool,
    hint: Option<String>,
    error: Option<String>,
    placeholder: Option<String>,
    autocomplete: Option<String>,
) -> Element {
    rsx! {
        TextField { id, label, value, on_edit, on_validate, size, disabled, read_only, required,
            autofocus, hint, error, placeholder, autocomplete, kind: TextKind::Password, revealable: true }
    }
}

/// Multiline draft. The counter follows the native maxlength unit (UTF-16).
/// The field grows with wrapped lines by default. Turn off autosizing to resize manually.
#[component]
pub fn TextArea(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    on_validate: Option<EventHandler<String>>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] read_only: bool,
    #[props(default)] required: bool,
    #[props(default)] autofocus: bool,
    #[props(default = true)] autosize: bool,
    #[props(default = true)] counter: bool,
    #[props(default = 4)] rows: u16,
    max_length: Option<usize>,
    hint: Option<String>,
    error: Option<String>,
    placeholder: Option<String>,
) -> Element {
    rsx! {
        TextField { id, label, value, on_edit, on_validate, size, disabled, read_only, required,
            autofocus, hint, error, placeholder, autosize, counter, rows, max_length, kind: TextKind::Multiline }
    }
}
