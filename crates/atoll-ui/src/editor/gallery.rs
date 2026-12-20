use super::*;
use crate::{Button, ControlSize, Spinner};
use dioxus::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;

const WELCOME: &str = "## Welcome to Driftwood\n\nThe **reef race** starts at sunset. Meet us at the *east pier*.\n\n\
    - Pick up a boat at the dock.\n- Use `/ready` to enter.\n\n> First boat past the lighthouse wins.";
const BEFORE: &str = "Reef race\nStart at the west pier.\nBring a boat.\nCheck the tide.\n\
    Follow the lanterns.\nPass the buoy.\nRound the island.\nFinish at the lighthouse.\nWait for the next race.\n";
const AFTER: &str = "Reef race\nStart at the east pier.\nBring a boat.\nCheck the tide.\n\
    Follow the lanterns.\nPass the buoy.\nRound the island.\nFinish at the lighthouse.\nCollect a medal.\nReturn to the dock.\n";

/// Draft, preview, comparison and configuration examples for both gallery themes.
#[component]
pub fn EditorGallery() -> Element {
    let mut welcome = use_signal(|| WELCOME.to_owned());
    let mut flags = use_signal(|| {
        vec![
            KeyValueRow::new(1, "race.enabled", "true"),
            KeyValueRow::new(2, "race.laps", "3"),
            KeyValueRow::new(3, "race.start", "east_pier"),
        ]
    });
    let course = json!({
        "name": "Reef race", "start": "east_pier", "enabled": true, "laps": 3,
        "checkpoints": ["pier", "buoy", "lighthouse"], "next_race": null
    });
    let gates: Vec<_> = (1..=104).map(|i| format!("Gate {i}")).collect();
    rsx! {
        div { class: "ui-stack ui-editor-gallery",
            h3 { "Write and preview" }
            MarkdownEditor {
                id: "race-welcome", label: "Welcome message", value: welcome(),
                on_change: move |text| welcome.set(text),
            }
            div { class: "ui-editor-cases",
                MarkdownEditor {
                    id: "race-published", label: "Published message", read_only: true, start_in_preview: true,
                    value: "### Race rules\n\nOne boat per team. Check the [course guide](https://example.invalid/guide).\n\n\
                        ```toml\nlaps = 3\n```",
                }
                MarkdownEditor {
                    id: "race-translation", label: "New translation", value: "", on_change: |_| {},
                    error: "Write a welcome message before submitting this translation.",
                }
            }
            div { class: "ui-row",
                for (state, class) in [("Hover", "ui-preview-hover"), ("Focus", "ui-preview-focus"), ("Active", "ui-preview-press")] {
                    span { class: "ui-caption", "{state}" }
                    span { class, Button { label: "Bold", size: ControlSize::Small } }
                }
                Button { label: "Save draft", disabled: true, size: ControlSize::Small }
                Button { label: "Save draft", pending: "Saving", size: ControlSize::Small }
            }
            h3 { "Review changes" }
            DiffView { before: BEFORE, after: AFTER, context: 1, label: "Race instructions" }
            DiffView {
                label: "Course settings", mode: DiffMode::Split,
                before: "course = reef\nlaps = 2\nhints = true\n",
                after: "course = reef\nlaps = 3\n",
            }
            DiffView { before: "true", after: "true", label: "Entry rules" }
            h3 { "Inspect JSON" }
            StructuredView {
                id: "race-course", label: "Course settings", value: course.clone(), initially_expanded: true,
            }
            div { class: "ui-editor-cases",
                StructuredView {
                    id: "race-matches", label: "Search results", initial_query: "pier", value: course.clone(),
                }
                StructuredView { id: "race-gates", label: "Course gates", value: json!(gates) }
                StructuredView { id: "race-summary", label: "Summary", value: course.clone() }
                StructuredView { id: "race-missing", label: "No matches", initial_query: "cave", value: course }
            }
            h3 { "Edit settings" }
            KeyValueEditor {
                id: "race-settings", label: "Race settings", rows: flags(),
                on_change: move |rows| flags.set(rows),
            }
            KeyValueEditor {
                id: "race-errors", label: "Check these settings",
                rows: vec![KeyValueRow::new(4, "laps", "0"), KeyValueRow::new(5, "laps", "3")],
                errors: BTreeMap::from([(4, KeyValueErrors { key: None, value: Some("Enter at least one lap.".into()) })]),
                on_change: |_| {},
            }
            div { class: "ui-editor-cases",
                KeyValueEditor { id: "race-empty", label: "Custom rules", rows: vec![], on_change: |_| {} }
                div { class: "ui-stack",
                    Spinner { label: "Refreshing settings" }
                    KeyValueEditor {
                        id: "race-locked", label: "Last saved rules", disabled: true,
                        rows: vec![KeyValueRow::new(6, "hints", "true")], on_change: |_| {},
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-editor-cases {
  display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,26rem),1fr));
  gap:var(--space-4); align-items:start;
}
.ui-editor-gallery > h3:not(:first-child) { margin-block-start:var(--space-4) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn gallery_covers_modes_and_states_without_duplicate_ids() {
        let html = dioxus::ssr::render_element(rsx! { EditorGallery {} });
        for part in [
            "ui-md-editor",
            "ui-markdown-view",
            "ui-code-block",
            "ui-structured",
            "ui-key-value-editor",
            "data-split=\"false\"",
            "data-split=\"true\"",
            "Show more",
            "<mark>pier</mark>",
            "No changes",
            "No matches",
            "No entries yet.",
            "Read only",
            "aria-busy=\"true\"",
            "ui-preview-hover",
            "ui-preview-focus",
            "ui-preview-press",
            "aria-invalid=\"true\"",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
        let mut ids = std::collections::HashSet::new();
        for attr in html.split(" id=\"").skip(1) {
            let id = attr.split('"').next().unwrap();
            assert!(ids.insert(id), "duplicate ID {id}");
        }
    }
}
