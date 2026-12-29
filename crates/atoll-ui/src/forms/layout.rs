use crate::{Glyph, Icon, focus_id};
use dioxus::prelude::*;

/// A named group of fields under a pixel heading. A child with class
/// `ui-form-wide` spans all of the available columns.
#[component]
pub fn FormSection(
    id: String,
    title: String,
    description: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        section {
            class: "ui-form-section", id: "{id}", aria_labelledby: "{id}-title",
            aria_describedby: description.as_ref().map(|_| format!("{id}-description")),
            h3 { id: "{id}-title", "{title}" }
            if let Some(ref text) = description {
                p { id: "{id}-description", "{text}" }
            }
            div { class: "ui-form-fields", {children} }
        }
    }
}

/// A native group of related controls. Disabling it also disables its native
/// descendants. Pass the same flag to custom controls with non-native actions.
#[component]
pub fn Fieldset(
    legend: String,
    children: Element,
    id: Option<String>,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! {
        fieldset { id, class: "ui-fieldset", disabled,
            legend { "{legend}" }
            div { class: "ui-stack", {children} }
        }
    }
}

/// One correction in reading order. Target a focusable control by its DOM ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormError {
    /// ID without a leading hash.
    pub field_id: String,
    /// The field's visible name.
    pub label: String,
    /// A specific instruction for correcting this field.
    pub message: String,
}

impl FormError {
    /// Pair a correction with its field label and focus target.
    pub fn new(
        field_id: impl Into<String>,
        label: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            field_id: field_id.into(),
            label: label.into(),
            message: message.into(),
        }
    }
}

/// Place before the fields. Supply the failed submission's errors together
/// and increment `submission` on each failed attempt, even for identical errors.
/// The summary receives focus once per attempt, never on each keystroke.
#[component]
pub fn ErrorSummary(
    id: String,
    errors: Vec<FormError>,
    #[props(default)] submission: u64,
) -> Element {
    let target = id.clone();
    use_effect(use_reactive((&submission,), move |(attempt,)| {
        if attempt != 0 {
            focus_id(&target);
        }
    }));
    let count = errors.len();
    let noun = if count == 1 { "error" } else { "errors" };
    rsx! {
        if count > 0 {
            div { class: "ui-form-errors", id: "{id}", role: "group", tabindex: "-1",
                aria_labelledby: "{id}-title", aria_describedby: "{id}-list",
                div { class: "ui-row", id: "{id}-title", role: "alert", aria_atomic: "true",
                    Icon { glyph: Glyph::Warning, size: 20 }
                    strong { "Fix {count} {noun} before continuing" }
                }
                ul { id: "{id}-list",
                    for entry in errors {
                        li {
                            a {
                                href: "#{entry.field_id}",
                                onclick: move |event| {
                                    event.prevent_default();
                                    focus_id(&entry.field_id);
                                },
                                "{entry.label} — {entry.message}"
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-form-section { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-2) }
.ui-forms-gallery > .ui-form-section + .ui-form-section {
    margin-block-start:var(--space-4); padding-block-start:var(--space-8);
    border-block-start:var(--stroke-hairline) solid var(--border);
}
.ui-form-section > p { color:var(--muted); max-inline-size:68ch }
.ui-form-fields {
    display:grid; align-items:start; gap:var(--space-6); padding-block-start:var(--space-2);
    grid-template-columns:repeat(auto-fit,minmax(min(100%,18rem),1fr));
}
.ui-form-wide { grid-column:1 / -1 }
.ui-fieldset {
    min-inline-size:0; margin:0; padding:var(--space-4);
    border:var(--stroke-hairline) solid var(--border);
}
.ui-fieldset > legend {
    max-inline-size:100%; padding-inline:var(--space-2);
    font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none;
}
.ui-fieldset:disabled > legend { color:var(--muted) }
.ui-form-errors {
    background:var(--danger-soft); color:var(--danger); padding:var(--space-4);
    border-inline-start:var(--stroke-strong) solid currentColor;
}
.ui-form-errors strong { font:var(--type-body); font-weight:600; letter-spacing:var(--tracking-body) }
.ui-form-errors ul { margin:var(--space-2) 0 0; padding-inline-start:var(--space-5) }
.ui-form-errors a { color:inherit; max-inline-size:100% }
.ui-form-errors:focus { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{TextField, forms::render};

    #[test]
    fn section_and_summary_target_the_same_labeled_input() {
        let html = render(|| {
            rsx! {
                ErrorSummary { id: "issues", submission: 1, errors: vec![FormError::new("name", "Name", "Choose another name.")] }
                FormSection { id: "map", title: "Map", description: "For the map browser.",
                    Fieldset { legend: "Preview",
                        TextField { id: "name", label: "Name", value: "", on_edit: |_| {}, error: "Choose another name." }
                    }
                    Fieldset { legend: "Live", disabled: true, "Locked" }
                }
            }
        });
        for part in [
            "aria-labelledby=\"map-title\"",
            "aria-describedby=\"map-description\"",
            "<legend>Preview</legend>",
            "disabled=true",
            "role=\"alert\"",
            "aria-describedby=\"issues-list\"",
            "Fix 1 error before continuing",
            "href=\"#name\"",
            "for=\"name\"",
            "id=\"name\"",
            "aria-describedby=\"name-error\"",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
    }

    #[test]
    fn a_valid_form_has_no_error_landmark() {
        let html = render(|| rsx! { ErrorSummary { id: "issues", errors: vec![] } });
        assert!(!html.contains("role=\"alert\""));
        assert!(!html.contains("id=\"issues\""));
    }
}
