//! Ordered steps for setup flows and event histories.

use crate::{Button, Glyph, Icon, ReadState};
use dioxus::prelude::*;

/// Ordered progress through a linear flow. `current` is zero-based. Set it
/// to the number of steps to mark the flow complete. Only completed steps
/// can be revisited, and only if the owner supplies `on_revisit`. Use
/// `disabled` to suspend those buttons during a write.
#[component]
pub fn Stepper(
    label: String,
    steps: Vec<String>,
    current: usize,
    on_revisit: Option<EventHandler<usize>>,
    #[props(default)] disabled: bool,
) -> Element {
    let count = steps.len();
    rsx! {
        div { class: "ui-stepper",
            if steps.is_empty() {
                p { class: "ui-caption", "No steps yet." }
            } else {
                ol { role: "list", aria_label: label,
                    for (index, step) in steps.iter().enumerate() {
                        li { key: "{index}", aria_current: (index == current).then_some("step"),
                            if index < current {
                                if let Some(revisit) = on_revisit {
                                    button { r#type: "button", class: "ui-step", disabled, title: step.clone(),
                                        onclick: move |_| revisit.call(index),
                                        Icon { glyph: Glyph::Check }
                                        span { class: "ui-nav-label", span { class: "ui-sr-only", "Revisit completed step, " } "{step}" }
                                    }
                                } else {
                                    span { class: "ui-step",
                                        Icon { glyph: Glyph::Check }
                                        span { span { class: "ui-sr-only", "Completed, " } "{step}" }
                                    }
                                }
                            } else {
                                span { class: "ui-step",
                                    span { class: "ui-step-index", aria_hidden: "true", "{index + 1}" }
                                    span {
                                        if index == current {
                                            span { class: "ui-step-position", "Step {index + 1} of {count}" }
                                        }
                                        "{step}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One event in caller-supplied reading order. Give each event a stable key
/// so that refreshing the list preserves focus on its optional action.
#[derive(Clone, PartialEq)]
pub struct TimelineEvent {
    /// Unique within the timeline.
    pub id: String,
    /// Short event heading.
    pub title: String,
    /// Context directly below the heading.
    pub subtitle: Option<String>,
    /// Localized date, time with zone or duration.
    pub stamp: Option<String>,
    /// Event summary.
    pub detail: String,
    /// Decorative glyph. The event number is used when omitted.
    pub icon: Option<Glyph>,
    /// Optional link or button following the summary.
    pub action: Option<Element>,
}

/// Chronological cards, paired across a center line when the container fits.
/// Set `stacked` for a single column even in a wide workspace.
#[component]
pub fn Timeline(
    label: String,
    events: ReadState<Vec<TimelineEvent>>,
    #[props(default)] stacked: bool,
    on_retry: Option<EventHandler<()>>,
) -> Element {
    let entries = match &events {
        ReadState::Ready(data) | ReadState::Stale { data, .. } => data.as_slice(),
        _ => &[],
    };
    rsx! {
        section { class: "ui-timeline", aria_label: label, "data-stacked": "{stacked}",
            if let ReadState::Loading = &events {
                p { class: "ui-loading", role: "status", "Loading events…" }
                div { aria_busy: "true", crate::Skeleton {} }
            } else if let ReadState::Failed { message } = &events {
                div { class: "ui-row",
                    p { role: "alert", "{message}" }
                    if let Some(retry) = on_retry {
                        Button { label: "Retry", icon: Glyph::Retry, on_press: retry }
                    }
                }
            } else {
                if let ReadState::Stale { last_updated, .. } = &events {
                    p { class: "ui-caption", role: "status", "Last updated {last_updated}" }
                }
                if entries.is_empty() {
                    p { class: "ui-caption", "No events yet." }
                } else {
                    ol { class: "ui-timeline-list", role: "list",
                        for (index, event) in entries.iter().enumerate() {
                            li { key: "{event.id}", class: "ui-timeline-card",
                                div { class: "ui-timeline-heading",
                                    span { class: "ui-timeline-icon", aria_hidden: "true",
                                        if let Some(glyph) = event.icon {
                                            Icon { glyph, size: 20 }
                                        } else {
                                            "{index + 1}"
                                        }
                                    }
                                    div {
                                        h3 { "{event.title}" }
                                        if let Some(subtitle) = &event.subtitle {
                                            p { "{subtitle}" }
                                        }
                                    }
                                    if let Some(stamp) = &event.stamp {
                                        span { class: "ui-timeline-stamp", "{stamp}" }
                                    }
                                }
                                div { class: "ui-timeline-detail",
                                    p { "{event.detail}" }
                                    {event.action.clone()}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-stepper { container: steps / inline-size }
.ui-stepper ol,.ui-timeline-list { list-style: none; margin: 0; padding: 0; display: grid }
.ui-stepper ol { gap: var(--space-2); grid-template-columns: repeat(auto-fit,minmax(min(100%,11rem),1fr)) }
.ui-step { display: flex; align-items: center; gap: var(--space-3); inline-size: 100%; block-size: 100%;
  min-block-size: var(--size-lg); padding: var(--space-2) var(--space-3); text-align: start;
  background: var(--canvas-band); border: var(--stroke-hairline) solid var(--border);
  color: var(--muted); font: var(--type-body); letter-spacing: var(--tracking-body); text-transform: none }
.ui-step-index,.ui-step .ui-icon { inline-size: var(--space-5); flex: none; text-align: center }
.ui-step-index { font-family: var(--font-mono,monospace) }
.ui-stepper [aria-current=step] .ui-step { background: var(--action); color: var(--on-action); border-color: var(--action-edge) }
.ui-stepper button { color: var(--text); border-color: var(--edge) }
.ui-stepper button:disabled { background: var(--canvas); color: var(--muted); border-color: var(--border) }
.ui-stepper button:enabled:hover,.ui-preview-hover .ui-stepper button:enabled { border-color: var(--edge-strong,var(--text)); background: var(--raised) }
.ui-stepper button:enabled:active,.ui-preview-press .ui-stepper button:enabled { background: var(--selected); color: var(--accent) }
.ui-preview-focus .ui-stepper button { outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui-step-position { display: none }
@container steps (width < 560px) {
  .ui-stepper ol { grid-template-columns: minmax(0,1fr) }
  .ui-stepper ol:has([aria-current]) li:not([aria-current],:has(button)),.ui-step-index { display: none }
  .ui-step-position { display: block; font: var(--type-label); letter-spacing: var(--tracking-label); text-transform: none }
}
.ui-timeline { container: events / inline-size }
.ui-timeline-list { --timeline-inset: var(--space-8); position: relative; align-items: start;
  padding-inline-start: var(--timeline-inset); gap: var(--space-6); grid-template-columns: minmax(0,1fr) }
.ui-timeline > p + .ui-timeline-list { margin-block-start: var(--space-4) }
.ui-timeline-list::before { content: ""; position: absolute; inset-block: var(--space-3) 0;
  inset-inline-start: var(--space-2); border-inline-start: var(--stroke-hairline) solid var(--edge) }
.ui-timeline-card { position: relative; background: var(--card); border: var(--stroke-hairline) solid var(--card-edge);
  transition: border-color var(--motion-base) var(--ease-standard) }
.ui-timeline-card:is(:hover,:focus-within),.ui-preview-hover .ui-timeline-card { border-color: var(--card-edge-hover,var(--text)) }
.ui-timeline-card::before { content: ""; position: absolute; inset-block-start: var(--space-3);
  inset-inline-start: calc(var(--space-1) - var(--timeline-inset) - var(--stroke-hairline));
  inline-size: var(--space-2); block-size: var(--space-2); background: var(--text); outline: var(--space-1) solid var(--canvas) }
.ui-timeline-heading,.ui-timeline-detail { padding: var(--space-6); gap: var(--space-3) }
.ui-timeline-heading { display: flex; align-items: center; flex-wrap: wrap; border-block-end: var(--stroke-hairline) solid var(--border) }
.ui-timeline-heading > div { flex: 1 1 8rem }
.ui-timeline-icon { display: grid; place-items: center; inline-size: var(--space-12); min-block-size: var(--space-12);
  background: var(--raised); font-family: var(--font-mono,monospace) }
.ui-timeline-heading h3 { font: 400 1.75rem/1.05 var(--font-display,sans-serif); letter-spacing: normal }
.ui-timeline-stamp { border: var(--stroke-hairline) solid var(--border); padding: var(--space-half) var(--space-2);
  font: var(--type-label); letter-spacing: var(--tracking-label); text-transform: none }
.ui-timeline-detail { display: grid; justify-items: start; grid-template-columns: minmax(0,1fr) }
.ui-timeline-card p { color: var(--muted) }
@container events (width >= 768px) {
  .ui-timeline[data-stacked=false] .ui-timeline-list { grid-template-columns: repeat(2,minmax(0,1fr));
    padding-inline-start: 0; gap: var(--space-10) calc(2 * var(--timeline-inset)) }
  .ui-timeline[data-stacked=false] .ui-timeline-list::before { inset-inline-start: 50% }
  .ui-timeline[data-stacked=false] .ui-timeline-card:nth-child(odd)::before {
    inset-inline-start: calc(100% + var(--timeline-inset) - var(--space-1) + var(--stroke-hairline)) }
  .ui-timeline[data-stacked=false] .ui-timeline-card:nth-child(even)::before { display: none }
}
@container events (width < 480px) {
  .ui-timeline-heading,.ui-timeline-detail { padding: var(--space-4) }
}
@media (forced-colors: active) {
  .ui-stepper [aria-current=step] .ui-step { border: var(--stroke-strong) solid Highlight }
  .ui-timeline-card::before { border: var(--stroke-strong) solid CanvasText }
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(crate) fn ProgressGallery() -> Element {
    let steps = ["Network", "Server", "Review"].map(String::from).to_vec();
    let events = [
        (
            "Import terrain",
            "Map editor",
            "The island and its spawn point passed validation.",
            Some(Glyph::Map),
        ),
        (
            "Build preview",
            "Resource pack",
            "Three changed textures are ready to inspect.",
            Some(Glyph::Box),
        ),
        (
            "Open playtest",
            "Preview group",
            "Invite builders to check the route from spawn.",
            None,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (title, subtitle, detail, icon))| TimelineEvent {
        id: index.to_string(),
        title: title.into(),
        subtitle: Some(subtitle.into()),
        stamp: Some(format!("08:{:02} UTC", index * 10)),
        detail: detail.into(),
        icon,
        action: (index == 1).then(|| rsx! { a { href: "#operations", "View build log" } }),
    })
    .collect::<Vec<_>>();
    rsx! {
        div { class: "ui-stack",
            h3 { "Setup progress" }
            Stepper { label: "Read-only progress", steps: steps.clone(), current: 1 }
            for (name, class) in [("Revisit", ""), ("Hover", "ui-preview-hover"), ("Keyboard focus", "ui-preview-focus"), ("Pressed", "ui-preview-press")] {
                div { class,
                    p { class: "ui-caption", "{name}" }
                    Stepper { label: name, steps: steps.clone(), current: 1, on_revisit: |_| {} }
                }
            }
            p { class: "ui-caption", "Saving changes. Previous steps are temporarily disabled." }
            Stepper { label: "Saving", steps: steps.clone(), current: 1, disabled: true, on_revisit: |_| {} }
            Stepper { label: "Finished", steps, current: 3 }
            Stepper { label: "Empty setup", steps: vec![], current: 0 }
            h3 { "Release timeline" }
            Timeline { label: "Preview release", events: ReadState::Ready(events.clone()) }
            div { class: "ui-preview-hover",
                Timeline { label: "Stacked, hover", stacked: true,
                    events: ReadState::Stale { data: events.into_iter().take(1).collect(), last_updated: "08:05 UTC".into() } }
            }
            Timeline { label: "New release", events: ReadState::Empty }
            Timeline { label: "Refresh", events: ReadState::Loading }
            Timeline { label: "Unavailable history", events: ReadState::Failed {
                message: "Release history is unavailable. Try again.".into()
            }, on_retry: |_| {} }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus::ssr::render_element;

    #[test]
    fn loading_history_announces_progress_outside_the_busy_placeholder() {
        let html = render_element(rsx! {
            Timeline { label: "Events", events: ReadState::Loading }
        });
        let (status, placeholder) = html.split_once("aria-busy=\"true\"").unwrap();
        assert!(status.contains("role=\"status\">Loading events…"));
        assert!(placeholder.contains("class=\"ui-skeleton\" aria-hidden=\"true\""));
    }

    #[test]
    fn only_completed_steps_can_be_revisited() {
        let steps = ["Network", "Server", "Review"].map(String::from).to_vec();
        let html = super::super::tests::render(|| {
            rsx! {
                Stepper { label: "Setup", steps: ["Network", "Server", "Review"].map(String::from).to_vec(),
                    current: 1, on_revisit: |_| {} }
            }
        });
        assert_eq!(html.matches("aria-current=\"step\"").count(), 1);
        assert!(html.contains("Step 2 of 3"));
        assert_eq!(html.matches("<button").count(), 1);
        assert!(html.split_once("</button>").is_some_and(|(first, rest)| {
            first.contains("Network") && rest.contains("Server") && rest.contains("Review")
        }));
        let done = render_element(rsx! { Stepper { label: "Setup", steps, current: 3 } });
        assert!(!done.contains("aria-current"));
        assert!(!done.contains("<button"));
        assert_eq!(done.matches("Completed, ").count(), 3);
    }

    #[test]
    fn timeline_keeps_the_last_known_events_in_dom_order() {
        let data = ["Import", "Build", "Test"].map(|name| TimelineEvent {
            id: name.into(),
            title: name.into(),
            subtitle: None,
            detail: "Complete".into(),
            stamp: None,
            icon: None,
            action: None,
        });
        let html = render_element(rsx! {
            Timeline { label: "Release", stacked: true, events: ReadState::Stale {
                data: data.into(), last_updated: "08:00 UTC".into()
            } }
        });
        assert!(html.contains("aria-label=\"Release\""));
        assert!(html.contains("data-stacked=\"true\""));
        assert!(html.contains("Last updated 08:00 UTC"));
        assert_eq!(html.matches("class=\"ui-timeline-card\"").count(), 3);
        assert!(html.find("Import") < html.find("Build") && html.find("Build") < html.find("Test"));
        assert!(CSS.contains("@container events (width >= 768px)"));
        assert!(CSS.contains("repeat(2,minmax(0,1fr))"));
    }
}
