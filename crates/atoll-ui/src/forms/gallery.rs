//! Static examples with synthetic content and no network operations.

use super::{choices::ChoiceExamples, color::ColorExamples, dates::DateExamples, *};
use crate::{ControlSize, TextField};
use dioxus::prelude::*;

/// Advanced input examples, rendered by the gallery in each theme.
#[component]
pub fn FormsGallery() -> Element {
    rsx! {
        div { class: "ui-stack ui-forms-gallery",
            DateExamples {}
            ColorExamples {}
            UploadExamples {}
            ChoiceExamples {}
            FormSection { id: "forms-review", title: "Check a release",
                description: "After a failed submission, each correction links back to its field.",
                div { class: "ui-form-wide",
                    ErrorSummary {
                        id: "forms-issues", submission: 1,
                        errors: vec![
                            FormError::new("forms-build", "Build name", "Choose a unique name."),
                            FormError::new("forms-route", "Route", "Enter a route for the lobby."),
                        ]
                    }
                }
                Fieldset { legend: "Map details",
                    TextField { id: "forms-build", label: "Build name", value: "Tide pools", required: true,
                        error: "Choose a unique name.", on_edit: |_| {} }
                }
                Fieldset { legend: "Destination",
                    TextField { id: "forms-route", label: "Route", value: "", required: true,
                        error: "Enter a route for the lobby.", on_edit: |_| {} }
                }
                Fieldset { legend: "Published version", disabled: true,
                    TextField { id: "forms-locked", label: "Live build", value: "Shallows", on_edit: |_| {},
                        hint: "Only the preview can change." }
                }
            }
        }
    }
}

fn file(id: &str, name: &str, status: FileStatus) -> FileEntry {
    FileEntry {
        id: id.into(),
        name: name.into(),
        size: 16384,
        status,
    }
}

#[component]
fn UploadExamples() -> Element {
    use ControlSize::{Large, Medium, Small};
    rsx! {
        FormSection { id: "forms-assets", title: "Files and inline edits",
            description: "Choose textures for a map. Select a name to edit it, then use Enter to save or Escape to cancel.",
            for (key, title, size, class) in [
                ("small", "Small", Small, ""), ("medium", "Medium", Medium, ""), ("large", "Large", Large, ""),
                ("hover", "Hover", Medium, "ui-preview-hover"), ("focus", "Focus", Medium, "ui-preview-focus"),
                ("press", "Pressed", Medium, "ui-preview-press"), ("empty", "Empty", Medium, ""),
                ("disabled", "Disabled", Medium, ""), ("edit", "Editing", Medium, ""),
                ("pending", "Saving", Medium, ""), ("error", "Error", Medium, ""),
                ("complete", "Complete", Medium, ""),
            ] {
                {
                    let disabled = key == "disabled";
                    let empty = key == "empty";
                    let failed = key == "error";
                    let files = match key {
                        "empty" => vec![],
                        "pending" => vec![
                            file("sea", "sea_glass.png", FileStatus::Uploading(Some(65))),
                            file("kelp", "kelp.png", FileStatus::Uploading(None)),
                        ],
                        "error" => vec![file("sea", "sea_glass.png", FileStatus::Error("The upload stopped. Try again.".into()))],
                        "complete" => vec![file("sea", "sea_glass.png", FileStatus::Complete)],
                        _ => vec![file("sea", "sea_glass.png", FileStatus::Queued)],
                    };
                    rsx! {
                        div { key: "{key}", class: "ui-stack {class}",
                            h4 { "{title}" }
                            InlineEdit { id: "forms-name-{key}", label: "Map name", size, disabled,
                                value: if empty { "" } else { "Glass beach" }, initial_editing: key == "edit",
                                pending: key == "pending", on_save: |_| {},
                                error: failed.then(|| "Another map uses this name.".to_owned()),
                            }
                            FileDropzone {
                                id: "forms-files-{key}", label: "Textures", size, disabled, files,
                                accept: ".png, image/webp", max_bytes: 2 * 1024 * 1024,
                                error: failed.then(|| "One texture needs attention.".to_owned()),
                                on_choose: |_| {}, on_remove: |_| {},
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn gallery_includes_the_open_picker_and_each_control_family() {
    let html = super::render(FormsGallery);
    for marker in [
        "ui-modal ui-date-dialog",
        "ui-date-range",
        "role=\"spinbutton\"",
        "ui-color-plane",
        "ui-dropzone",
        "aria-valuenow=\"65\"",
        "ui-form-chips",
        "ui-form-listbox",
        "ui-inline-edit",
        "ui-edit-value",
        "ui-form-section",
        "ui-fieldset",
        "ui-form-errors",
        "href=\"#forms-route\"",
        "ui-preview-hover",
        "ui-preview-focus",
        "ui-preview-press",
    ] {
        assert!(html.contains(marker), "missing form example {marker}");
    }
}
