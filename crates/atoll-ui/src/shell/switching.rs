//! Disclosures and mutually exclusive local view choices.

use crate::{Choice, Glyph, Icon, focus_id};
use dioxus::prelude::*;
use std::rc::Rc;

/// Whether opening a panel closes its siblings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccordionMode {
    /// At most one panel is open. Pressing its header again closes it.
    #[default]
    Single,
    /// Every header toggles its panel independently.
    Multiple,
}

/// One keyed disclosure. Closed panels stay mounted to retain local edits.
#[derive(Clone, PartialEq)]
pub struct AccordionItem {
    /// Unique HTML-safe key within this accordion.
    pub id: String,
    /// Visible header and accessible panel name.
    pub label: String,
    /// Body of the disclosure.
    pub content: Element,
    /// Prevent interaction with the header and skip it on arrow navigation.
    pub disabled: bool,
}

fn toggle(open: &mut Vec<String>, mode: AccordionMode, key: &str) {
    if mode == AccordionMode::Single {
        open.truncate(1);
    }
    let closing = open.iter().any(|id| id == key);
    open.retain(|id| mode == AccordionMode::Multiple && id != key);
    if !closing {
        open.push(key.to_owned());
    }
}

// Only enabled keys appear in this list. Tab still reaches every disclosure
// header, but enters the radio group through a single focus stop.
fn destination<'a>(
    enabled: &'a [String],
    from: &str,
    key: Key,
    horizontal: bool,
) -> Option<&'a str> {
    let index = enabled.iter().position(|id| id == from)?;
    let key = match key {
        Key::ArrowLeft if horizontal => Key::ArrowUp,
        Key::ArrowRight if horizontal => Key::ArrowDown,
        other => other,
    };
    let next = super::keyboard::target(key, Some(index), enabled.len())?;
    Some(&enabled[next])
}

fn keyboard(
    id: String,
    from: String,
    enabled: Rc<[String]>,
    select: Option<EventHandler<String>>,
) -> impl FnMut(KeyboardEvent) {
    move |event| {
        if !super::keyboard::owns(&event) {
            return;
        }
        if let Some(next) = destination(&enabled, &from, event.key(), select.is_some()) {
            event.prevent_default();
            event.stop_propagation();
            focus_id(&format!("{id}-option-{next}"));
            if let Some(select) = select {
                select.call(next.to_owned());
            }
        }
    }
}

/// A stack of collapsible panels with a document-unique ID prefix.
/// Up, Down, Home and End move among enabled headers without opening them.
/// Supply stable item keys in `initially_open`, in priority order for single mode.
#[component]
pub fn Accordion(
    id: String,
    items: Vec<AccordionItem>,
    #[props(default)] mode: AccordionMode,
    #[props(default)] initially_open: Vec<String>,
) -> Element {
    let enabled: Rc<[String]> = items
        .iter()
        .filter(|item| !item.disabled)
        .map(|item| item.id.clone())
        .collect();
    let mut open = use_signal(|| {
        initially_open
            .into_iter()
            .filter(|key| enabled.contains(key))
            .collect::<Vec<_>>()
    });
    let expanded = open.read();
    let is_open = |item: &AccordionItem| {
        !item.disabled
            && match mode {
                AccordionMode::Single => expanded.first() == Some(&item.id),
                AccordionMode::Multiple => expanded.contains(&item.id),
            }
    };
    // Avoid a landmark for every panel in large, independently open groups.
    let role = if mode == AccordionMode::Multiple && items.len() > 6 {
        "group"
    } else {
        "region"
    };
    rsx! {
        div { class: "ui-accordion", id: id.clone(),
            for item in &items {
                div { class: "ui-accordion-item", key: "{item.id}",
                    h3 {
                        button {
                            class: "ui-accordion-trigger", r#type: "button", id: "{id}-option-{item.id}",
                            aria_expanded: "{is_open(item)}", aria_controls: "{id}-panel-{item.id}",
                            disabled: item.disabled, title: item.label.clone(),
                            onkeydown: keyboard(id.clone(), item.id.clone(), enabled.clone(), None),
                            onclick: {
                                let key = item.id.clone();
                                move |_| toggle(&mut open.write(), mode, &key)
                            },
                            span { class: "ui-nav-label", "{item.label}" }
                            Icon { glyph: if item.disabled { Glyph::Lock } else { Glyph::Plus }, size: 20 }
                        }
                    }
                    div {
                        class: "ui-accordion-panel", role, id: "{id}-panel-{item.id}",
                        aria_labelledby: "{id}-option-{item.id}", hidden: !is_open(item),
                        {item.content.clone()}
                    }
                }
            }
        }
    }
}

/// Controlled, single-choice view switcher. Use a unique ID prefix and update
/// `selected` on `on_select`. Arrows wrap and immediately select the focused view.
/// Keep route changes in links and use [`crate::Tabs`] for separate tab panels.
#[component]
pub fn SegmentedControl(
    id: String,
    label: String,
    options: Vec<Choice>,
    selected: String,
    on_select: EventHandler<String>,
) -> Element {
    crate::preferences::use_filter(&id, &selected, &options, on_select);
    if options.is_empty() {
        return rsx! { p { id, class: "ui-caption", role: "status", "{label} · No views available." } };
    }
    let enabled: Rc<[String]> = options
        .iter()
        .filter(|option| !option.disabled)
        .map(|option| option.id.clone())
        .collect();
    let stop = enabled
        .iter()
        .find(|key| **key == selected)
        .or_else(|| enabled.first());
    rsx! {
        div { class: "ui-segments", id: id.clone(), role: "radiogroup", aria_label: label,
            for option in &options {
                button {
                    class: "ui-segment", key: "{option.id}", id: "{id}-option-{option.id}",
                    r#type: "button", role: "radio", aria_checked: "{option.id == selected}",
                    tabindex: if stop == Some(&option.id) { "0" } else { "-1" }, disabled: option.disabled,
                    title: option.label.clone(),
                    onkeydown: keyboard(id.clone(), option.id.clone(), enabled.clone(), Some(on_select)),
                    onclick: {
                        let key = option.id.clone();
                        let changed = !option.disabled && key != selected;
                        move |_| { if changed { on_select.call(key.clone()); } }
                    },
                    if option.disabled { Icon { glyph: Glyph::Lock } }
                    span { class: "ui-nav-label", "{option.label}" }
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-accordion { display: grid; grid-template-columns: minmax(0,1fr); gap: var(--space-4) }
.ui-accordion-item { background: var(--card); border: var(--stroke-hairline) solid var(--card-edge);
  transition: border-color var(--motion-base) var(--ease-standard) }
.ui-accordion-item:has(.ui-accordion-trigger:enabled:hover),.ui-switch-hover .ui-accordion-item { border-color: var(--card-edge-hover, var(--text)) }
.ui-accordion-trigger {
  display: flex; align-items: center; justify-content: space-between; gap: var(--space-4);
  inline-size: 100%; padding: var(--space-4); text-align: start; text-transform: none;
  font: 400 1.75rem/1.1 var(--font-display); letter-spacing: var(--tracking-subhead) }
.ui-accordion-trigger .ui-icon { color: var(--muted); transition: transform var(--motion-base) var(--ease-standard) }
.ui-accordion-trigger[aria-expanded=true] .ui-icon { transform: rotate(45deg) }
.ui-accordion-trigger:enabled:is(:hover,.ui-switch-hover .ui-accordion-trigger) { text-decoration: underline; text-underline-offset: var(--space-1) }
.ui-accordion-trigger:enabled:is(:active,.ui-switch-active .ui-accordion-trigger) { background: var(--selected) }
.ui-accordion-panel { padding: 0 var(--space-4) var(--space-4); color: var(--muted); font: var(--type-body); letter-spacing: var(--tracking-body) }
.ui-segments { display: flex; flex-wrap: wrap; align-self: start; max-inline-size: 100%; gap: var(--space-1); padding: var(--space-1);
  background: var(--canvas-band); border: var(--stroke-hairline) solid var(--card-edge) }
.ui-segment {
  position: relative; flex: 1 1 auto; display: flex; align-items: center; justify-content: center; gap: var(--space-1);
  min-block-size: max(var(--ui-target),var(--space-10)); padding: var(--space-2) var(--space-3);
  font: var(--type-label); text-transform: none; letter-spacing: var(--tracking-label);
  border: var(--stroke-hairline) solid var(--card-edge); background: var(--raised) }
.ui-segment[aria-checked=true] { color: var(--on-action); background: var(--action); border-color: var(--action-edge) }
.ui-segment[aria-checked=true]::after { content: ""; position: absolute; inset: auto 30% var(--space-half); border-block-end: var(--stroke-strong) solid currentColor }
.ui-segment:enabled:is(:hover,.ui-switch-hover .ui-segment) { border-color: var(--card-edge-hover, var(--text)) }
.ui-segment:enabled:is(:active,.ui-switch-active .ui-segment) { color: var(--on-action); background: var(--action-pressed) }
.ui-segment:disabled,.ui-accordion-trigger:disabled { background: var(--canvas); color: var(--muted); border-color: var(--border) }
.ui-switch-focus :is(.ui-segment[aria-checked=true],.ui-accordion-trigger) { outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui-switch-examples { display: grid; gap: var(--space-6); grid-template-columns: repeat(auto-fit,minmax(min(100%,24rem),1fr)) }
@media (prefers-reduced-motion: no-preference) {
  .ui-accordion-panel:not([hidden]) { animation: ui-accordion-reveal var(--motion-base) var(--ease-standard) }
  @keyframes ui-accordion-reveal { from { opacity: 0; filter: blur(2px) } }
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(crate) fn SwitchingGallery() -> Element {
    let items = |state: bool| {
        [
            ("status", "Server health", "All three instances are ready."),
            ("queue", "Queue", "No players are waiting."),
            ("changes", "Changes", "Review changes before publishing."),
        ]
        .into_iter()
        .map(|(key, label, text)| AccordionItem {
            id: key.into(),
            label: label.into(),
            disabled: !state && key == "changes",
            content: if state && key == "status" {
                rsx! { p { role: "status", "Checking instances…" } }
            } else if state && key == "changes" {
                rsx! { p { role: "alert", "Could not load changes. Refresh to try again." } }
            } else {
                rsx! { p { "{text}" } }
            },
        })
        .collect::<Vec<_>>()
    };
    rsx! {
        h3 { "Accordion" }
        div { class: "ui-switch-examples",
            div {
                p { class: "ui-eyebrow", "Single" }
                Accordion { id: "nav-single", items: items(false), initially_open: vec!["status".into()] }
            }
            div {
                p { class: "ui-eyebrow", "Multiple" }
                Accordion { id: "nav-multiple", items: items(true), mode: AccordionMode::Multiple,
                    initially_open: vec!["status".into(), "queue".into(), "changes".into()] }
            }
        }
        h3 { "Disclosure" }
        div { class: "ui-switch-examples",
            details { class: "ui-disclosure",
                summary { "Pinned entries" }
                p { "Three entries and two artifacts are pinned to this release." }
            }
            details { class: "ui-disclosure", open: true,
                summary { "Camera steps" }
                p { "Zoom moves in 25% steps. Home fits the map." }
            }
        }
        h3 { "View switching and header states" }
        div { class: "ui-switch-examples",
            for (state, caption) in [("default", "Default"), ("hover","Hover"), ("focus","Keyboard focus"), ("active","Pressed")] {
                div { class: "ui-stack ui-switch-{state}", key: "{state}",
                    p { class: "ui-eyebrow", "{caption}" }
                    SegmentedControl { id: "nav-view-{state}", label: "Map view · {caption}", selected: "grid",
                        options: vec![Choice::new("grid", "Grid"), Choice::new("list", "List"),
                            Choice { disabled: true, ..Choice::new("3d", "3D") }], on_select: |_| {} }
                    if state == "hover" {
                        p { class: "ui-caption ui-loading", role: "status", "Loading maps…" }
                    } else if state == "focus" {
                        p { class: "ui-caption", "No maps in this view." }
                    } else if state == "active" {
                        p { class: "ui-caption", role: "alert", "Maps could not load. Refresh to try again." }
                    } else {
                        p { class: "ui-caption", "3 maps" }
                    }
                    Accordion { id: "nav-header-{state}", items: items(false).into_iter().take(1).collect::<Vec<_>>() }
                }
            }
        }
        SegmentedControl { id: "nav-view-empty", label: "Saved views", options: vec![], selected: "", on_select: |_| {} }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn single_replaces_and_multiple_preserves_open_panels() {
        let mut open = vec!["one".to_owned(), "two".to_owned()];
        toggle(&mut open, AccordionMode::Single, "two");
        assert_eq!(open, ["two"]);
        toggle(&mut open, AccordionMode::Single, "two");
        assert!(open.is_empty());
        for id in ["one", "two", "one"] {
            toggle(&mut open, AccordionMode::Multiple, id);
        }
        assert_eq!(open, ["two"]);
    }

    #[test]
    fn navigation_wraps_and_leaves_activation_to_buttons() {
        let keys = ["first", "last"].map(String::from);
        assert_eq!(
            destination(&keys, "first", Key::ArrowUp, false),
            Some("last")
        );
        assert_eq!(
            destination(&keys, "last", Key::ArrowDown, false),
            Some("first")
        );
        assert_eq!(destination(&keys, "last", Key::Home, false), Some("first"));
        assert_eq!(destination(&keys, "first", Key::End, true), Some("last"));
        assert_eq!(destination(&keys, "first", Key::ArrowRight, false), None);
        assert_eq!(
            destination(&keys, "first", Key::ArrowRight, true),
            Some("last")
        );
        assert_eq!(
            destination(&keys, "first", Key::ArrowLeft, true),
            Some("last")
        );
        assert_eq!(destination(&keys, "removed", Key::ArrowDown, true), None);
        assert_eq!(destination(&keys, "first", Key::Enter, true), None);
        assert_eq!(destination(&[], "first", Key::End, true), None);
    }

    #[test]
    fn panels_are_linked_and_single_mode_honors_only_one_initial_key() {
        let items = ["first", "last"].map(|key| AccordionItem {
            id: key.into(),
            label: key.into(),
            content: rsx! { "Panel" },
            disabled: false,
        });
        for (mode, count) in [(AccordionMode::Single, 1), (AccordionMode::Multiple, 2)] {
            let html = dioxus::ssr::render_element(rsx! {
                Accordion { id: "settings", mode, items: items.to_vec(), initially_open: vec!["first".into(), "last".into()] }
            });
            assert_eq!(html.matches("aria-expanded=\"true\"").count(), count);
            assert_eq!(html.matches("hidden=true").count(), 2 - count);
            for key in ["first", "last"] {
                assert!(html.contains(&format!("aria-controls=\"settings-panel-{key}\"")));
                assert!(html.contains(&format!("id=\"settings-panel-{key}\"")));
                assert!(html.contains(&format!("aria-labelledby=\"settings-option-{key}\"")));
                assert!(html.contains(&format!("id=\"settings-option-{key}\"")));
            }
        }
    }

    #[component]
    fn Views(selected: String) -> Element {
        rsx! {
            SegmentedControl { id: "view", label: "View", selected, on_select: |_| {},
                options: vec![Choice { disabled: true, ..Choice::new("old", "Archive") }, Choice::new("map", "Map")] }
        }
    }

    #[test]
    fn segments_have_one_tab_stop_even_if_the_selection_disappears() {
        for selected in ["map", "removed"] {
            let html = dioxus::ssr::render_element(rsx! { Views { selected } });
            assert!(html.contains("role=\"radiogroup\""));
            assert_eq!(html.matches("role=\"radio\"").count(), 2);
            assert_eq!(
                html.matches("aria-checked=\"true\"").count(),
                usize::from(selected == "map")
            );
            assert_eq!(html.matches("tabindex=\"0\"").count(), 1);
            assert!(html.contains("disabled=true"));
        }
    }
}
