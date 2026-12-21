use super::format::{Format, apply};
use crate::{
    Glyph, Icon, MarkdownView, PaneFrame, TextArea, ToolbarAction, ToolbarPriority, focus_id,
};
use dioxus::prelude::*;
use std::ops::Range;

// Dioxus exposes the textarea value but not the selection endpoints.
#[cfg(target_arch = "wasm32")]
fn textarea(id: &str) -> Option<web_sys::HtmlTextAreaElement> {
    use wasm_bindgen::JsCast;
    web_sys::window()?
        .document()?
        .get_element_by_id(id)?
        .dyn_into()
        .ok()
}

fn selected(_id: &str) -> Option<(String, Range<usize>)> {
    #[cfg(target_arch = "wasm32")]
    {
        let area = textarea(_id)?;
        let start = area.selection_start().ok()?? as usize;
        let end = area.selection_end().ok()?? as usize;
        Some((area.value(), start..end))
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

fn restore(_id: &str, _selection: Range<usize>) {
    #[cfg(target_arch = "wasm32")]
    if let Some(area) = textarea(_id) {
        let _ = area.focus();
        let _ = area.set_selection_range(_selection.start as u32, _selection.end as u32);
    }
}

// Keep both panels mounted when switching tabs so a phone retains selection,
// scroll position and native undo history. Wide panes show both simultaneously.
#[component]
fn EditorTabs(id: String, label: String, mut preview: Signal<bool>) -> Element {
    let select = {
        let id = id.clone();
        move |next: bool| {
            preview.set(next);
            let name = if next { "preview" } else { "write" };
            focus_id(&format!("{id}-tab-{name}"));
        }
    };
    rsx! {
        div { class: "ui-tablist", role: "tablist", aria_label: "{label} view",
            onkeydown: {
                let mut select = select.clone();
                move |event| {
                    if event.is_composing() || !event.default_action_enabled() || !event.modifiers().is_empty() {
                        return;
                    }
                    let next = match event.key() {
                        Key::ArrowLeft | Key::ArrowRight => !preview(),
                        Key::Home => false,
                        Key::End => true,
                        _ => return,
                    };
                    event.prevent_default();
                    event.stop_propagation();
                    select(next);
                }
            },
            for (name, title, next) in [("write", "Write", false), ("preview", "Preview", true)] {
                button {
                    class: "ui-tab", r#type: "button", role: "tab", id: "{id}-tab-{name}",
                    aria_controls: "{id}-panel-{name}", aria_selected: "{preview() == next}",
                    tabindex: if preview() == next { "0" } else { "-1" },
                    onclick: { let mut select = select.clone(); move |_| select(next) },
                    "{title}"
                }
            }
        }
    }
}

/// Controlled Markdown draft. Supply a document-unique `id` and return edits
/// through `value`. Omit `on_change` or set `read_only` to keep the draft selectable
/// without allowing changes. Narrow panes can open on the preview tab.
#[component]
pub fn MarkdownEditor(
    id: String,
    label: String,
    value: String,
    on_change: Option<EventHandler<String>>,
    #[props(default)] read_only: bool,
    #[props(default)] start_in_preview: bool,
    error: Option<String>,
) -> Element {
    let read_only = read_only || on_change.is_none();
    let preview = use_signal(|| start_in_preview);
    let mut narrow = use_signal(|| true);
    let mut pending = use_signal(|| None::<Range<usize>>);
    // Set the selection after Dioxus has applied the new controlled value.
    let target = id.clone();
    use_effect(move || {
        if let Some(range) = pending() {
            pending.set(None);
            restore(&target, range);
        }
    });
    let format = use_callback({
        let id = id.clone();
        move |action| {
            if !read_only
                && let Some(change) = on_change
                && let Some((text, range)) = selected(&id)
            {
                let edit = apply(action, &text, range);
                change.call(edit.text);
                pending.set(Some(edit.selection));
            }
        }
    });
    let count = value.chars().count();
    let unit = if count == 1 {
        "character"
    } else {
        "characters"
    };
    let shortcuts = Format::ALL
        .into_iter()
        .filter_map(Format::shortcuts)
        .collect::<Vec<_>>()
        .join(" ");
    let tabbed = narrow();
    let commands = Format::ALL
        .into_iter()
        .filter(|_| !read_only)
        .map(|command| {
            let priority = match command {
                Format::Bold | Format::Italic => ToolbarPriority::Primary,
                Format::Code | Format::Link => ToolbarPriority::Secondary,
                Format::Heading | Format::List | Format::Quote => ToolbarPriority::Tertiary,
            };
            ToolbarAction::new(command.label(), priority, move || format.call(command))
                .disabled(tabbed && preview())
                .controls(id.clone())
        })
        .collect();
    rsx! {
        PaneFrame {
            title: label.clone(),
            commands,
            actions: rsx! {
                if read_only {
                    span { class: "ui-row ui-caption", Icon { glyph: Glyph::Lock } "Read only" }
                }
            },
            div {
                class: "ui-md-editor ui-tabs", "data-size": "sm", "data-preview": "{preview()}",
                onresize: move |event| {
                    if let Ok(size) = event.get_content_box_size() {
                        let next = size.width < 768.0;
                        if next != narrow() { narrow.set(next); }
                    }
                },
                EditorTabs { id: id.clone(), label: label.clone(), preview }
                div { class: "ui-md-panes",
                    div {
                        class: "ui-md-write", id: "{id}-panel-write",
                        role: tabbed.then_some("tabpanel"),
                        aria_labelledby: tabbed.then(|| format!("{id}-tab-write")),
                        aria_keyshortcuts: (!read_only).then_some(shortcuts),
                        onkeydown: move |event| {
                            if !read_only && event.default_action_enabled() && !event.is_composing()
                                && let Some(action) = Format::shortcut(event.key(), event.modifiers()) {
                                event.prevent_default();
                                event.stop_propagation();
                                if !event.is_auto_repeating() { format.call(action); }
                            }
                        },
                        TextArea {
                            id: id.clone(), label: "Markdown", value: value.clone(),
                            placeholder: "Write a message…", rows: 12, autosize: false, counter: false,
                            hint: (!read_only).then(|| "Ctrl or ⌘ + B for bold, I for italic, K for a link".to_owned()),
                            read_only, error,
                            on_edit: move |text| {
                                if !read_only && let Some(change) = on_change { change.call(text); }
                            }
                        }
                    }
                    div { class: "ui-md-preview", id: "{id}-panel-preview", tabindex: "0",
                        role: if tabbed { "tabpanel" } else { "region" },
                        aria_labelledby: if tabbed { "{id}-tab-preview" } else { "{id}-preview-label" },
                        span { class: "ui-field-label", id: "{id}-preview-label", "Preview" }
                        if value.is_empty() {
                            p { class: "ui-field-help", "Your message will appear here." }
                        } else {
                            MarkdownView { source: value }
                        }
                    }
                }
            }
            footer { class: "ui-pane-foot ui-md-footer",
                span { class: "ui-caption", "{count} {unit}" }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-md-editor { background:var(--surface) }
.ui-md-editor .ui-tablist { display:none }
.ui-md-panes {
  display:grid; grid-template-columns:repeat(2,minmax(0,1fr));
  padding:var(--space-4); gap:var(--space-6); align-items:start;
}
.ui-md-editor .ui-md-panes > * { margin:0 }
.ui-md-write textarea { font:var(--type-code); letter-spacing:var(--tracking-code); tab-size:4 }
.ui-pane:fullscreen .ui-md-write textarea { min-block-size:60dvh }
.ui-md-preview { display:grid; gap:var(--space-3); max-block-size:60dvh; overflow:auto; position:relative; padding:var(--space-1) }
.ui-md-preview > .ui-field-label { color:var(--muted) }
.ui-md-footer .ui-caption { margin-inline-start:auto }
@container ui-pane (width < 768px) {
  .ui-md-editor .ui-tablist { display:flex; padding:var(--space-3) var(--space-3) var(--space-1) }
  .ui-md-panes { grid-template-columns:minmax(0,1fr); padding:var(--space-3) }
  .ui-md-editor[data-preview=true] .ui-md-write,
  .ui-md-editor[data-preview=false] .ui-md-preview { display:none }
  .ui-md-preview > .ui-field-label { display:none }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn editor_connects_tabs_shortcuts_controlled_field_preview_and_count() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                MarkdownEditor { id: "draft", label: "Welcome", value: "**Hi🌊**", on_change: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for expected in [
            "role=\"toolbar\"",
            "role=\"tablist\"",
            "aria-controls=\"draft-panel-preview\"",
            "aria-labelledby=\"draft-tab-write\"",
            "id=\"draft-tab-preview\"",
            "aria-selected=\"true\"",
            "aria-keyshortcuts=\"Control+B Meta+B Control+I Meta+I Control+K Meta+K\"",
            "ui-md-write",
            "<textarea",
            "for=\"draft\"",
            "aria-describedby=\"draft-hint\"",
            "ui-md-preview",
            "<strong>Hi🌊</strong>",
            "7 characters",
        ] {
            assert!(html.contains(expected), "{expected} in {html}");
        }
        for action in Format::ALL {
            assert!(html.contains(&format!(">{}<", action.label())));
        }
    }

    #[test]
    fn updated_draft_replaces_preview_and_respects_new_read_only_state() {
        let mut dom = VirtualDom::new(|| {
            let locked = dioxus::core::generation() > 0;
            let value = if locked {
                "</textarea><script>text</script>"
            } else {
                "*draft*"
            };
            rsx! {
                MarkdownEditor { id: "note", label: "Note", value, read_only: locked, on_change: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let first = dioxus::ssr::render(&dom);
        assert!(first.contains("<em>draft</em>") && first.contains(">Bold<"));
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        let locked = dioxus::ssr::render(&dom);
        assert_eq!(locked.matches("</textarea>").count(), 1);
        assert!(locked.contains("readonly") && locked.contains("&#60;script&#62;"));
        assert!(!locked.contains("<script>") && !locked.contains("<em>draft</em>"));
        assert!(!locked.contains(">Bold<") && !locked.contains("aria-keyshortcuts"));
    }

    #[test]
    fn read_only_keeps_the_text_selectable_and_omits_edits() {
        let html = dioxus::ssr::render_element(rsx! {
            MarkdownEditor { id: "review", label: "Review", value: "", read_only: true, start_in_preview: true }
        });
        assert!(html.contains("readonly") && html.contains("Read only"));
        assert!(!html.contains("aria-keyshortcuts") && !html.contains(">Bold<"));
        assert!(html.contains("data-preview=\"true\"") && html.contains("0 characters"));
        assert!(html.contains("Your message will appear here."));
    }
}
