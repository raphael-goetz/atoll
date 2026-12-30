//! Notification history is a controlled view of the current reader's feed.

use crate::{
    Alert, AlertTone, Button, ControlSize, EmptyKind, EmptyState, Glyph, Popover, Skeleton, Tag,
    TagSize, TagTone,
};
use dioxus::prelude::*;
use std::collections::HashMap;

/// One authorized plain-text notification. Use a distinct day label for each
/// calendar day and format dates and times in the same time zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Stable identifier emitted by `on_open`.
    pub id: String,
    /// Localized group heading, such as “Today”.
    pub day: String,
    /// Display time within the day.
    pub time: String,
    /// Reader-visible summary without private notes.
    pub summary: String,
    /// Last confirmed read state.
    pub unread: bool,
}

// Preserve caller order even if events from different days are interleaved.
fn by_day(items: &[Notification]) -> Vec<(&str, Vec<&Notification>)> {
    let mut groups = Vec::new();
    let mut indices = HashMap::new();
    for item in items {
        let index = indices.entry(&item.day).or_insert_with(|| {
            groups.push((item.day.as_str(), Vec::new()));
            groups.len() - 1
        });
        groups[*index].1.push(item);
    }
    groups
}

fn entry(item: &Notification, on_open: Option<EventHandler<String>>) -> Element {
    let content = rsx! {
        span { class: "ui-row",
            span { class: "ui-notification-time", "{item.time}" }
            if item.unread { Tag { label: "Unread", tone: TagTone::Blue, size: TagSize::Small } }
        }
        span { "{item.summary}" }
    };
    if let Some(open) = on_open {
        let id = item.id.clone();
        rsx! {
            button { class: "ui-notification-entry", r#type: "button",
                onclick: move |_| open.call(id.clone()), {content}
            }
        }
    } else {
        rsx! { div { class: "ui-notification-entry", {content} } }
    }
}

/// A bell with a live unread count and a non-modal, day-grouped history.
/// Pass the complete feed in display order. The owner handles opening records,
/// persisting read state and returning updated items. Opening the panel alone
/// does not acknowledge anything. Omit `on_open` for a read-only list.
/// A `compact` trigger shows the bell and count. Set `empty_guidance` to
/// describe the relevant event source for the current workspace.
#[component]
pub fn NotificationCenter(
    id: String,
    items: Vec<Notification>,
    on_mark_all_read: EventHandler<()>,
    on_open: Option<EventHandler<String>>,
    #[props(default)] initial_open: bool,
    #[props(default)] disabled: bool,
    #[props(default)] loading: bool,
    #[props(default)] marking_read: bool,
    error: Option<String>,
    #[props(default)] compact: bool,
    #[props(default = "Replies and case updates will appear here.".into())] empty_guidance: String,
) -> Element {
    let unread = items.iter().filter(|item| item.unread).count();
    let loading = loading && error.is_none();
    let label = if items.is_empty() && error.is_some() {
        "Notifications unavailable".to_owned()
    } else if items.is_empty() && loading {
        "Loading notifications".to_owned()
    } else if unread == 1 {
        "1 unread notification".to_owned()
    } else {
        format!("{unread} unread notifications")
    };
    let unavailable = unread == 0 || loading || error.is_some();
    rsx! {
        div { class: "ui-notification-center",
            span { class: "ui-sr-only", role: "status", aria_live: "polite", aria_atomic: "true", "{label}" }
            Popover { id: id.clone(), label, icon: Glyph::Bell, title: "Notifications", initial_open, disabled,
                compact_label: compact.then(|| match (items.is_empty(), error.is_some(), loading) {
                    (true, true, _) => "!".into(),
                    (true, _, true) => "…".into(),
                    _ => crate::format_number(unread),
                }),
                if let Some(error) = error {
                    Alert { tone: AlertTone::Danger, title: "Notifications unavailable", body: error }
                } else if loading {
                    p { class: "ui-loading", role: "status", "Loading notifications…" }
                } else if items.is_empty() {
                    EmptyState { kind: EmptyKind::FirstUse, title: "No notifications",
                        guidance: empty_guidance, compact: true, illustration: true }
                }
                if !items.is_empty() {
                    div { class: "ui-row ui-notification-actions",
                        if unread == 0 { span { class: "ui-caption", "All read" } }
                        Button { label: "Mark all read", icon: Glyph::Check, size: ControlSize::Small,
                            disabled: unavailable && !marking_read, pending: marking_read.then(|| "Marking read".to_owned()),
                            on_press: on_mark_all_read }
                    }
                }
                div { class: "ui-notification-list", aria_busy: loading.then_some("true"),
                    if items.is_empty() && loading {
                        Skeleton {} Skeleton {}
                    }
                    for (index, (day, rows)) in by_day(&items).into_iter().enumerate() {
                        div { key: "{day}",
                            h3 { id: "{id}-day-{index}", class: "ui-caption", "{day}" }
                            ul { aria_labelledby: "{id}-day-{index}",
                                for item in rows {
                                    li { key: "{item.id}", {entry(item, on_open)} }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-notification-center { inline-size:fit-content; max-inline-size:100% }
.ui-notification-center .ui-popover { inline-size:24rem; grid-template-columns:minmax(0,1fr) }
.ui-notification-actions { justify-content:space-between }
.ui-notification-list { display:grid; gap:var(--space-4) }
.ui-notification-list:empty { display:none }
.ui-notification-list ul { list-style:none; padding:0; margin:var(--space-2) 0 0 }
.ui-notification-list li { border-block-start:var(--stroke-hairline) solid var(--border) }
.ui-notification-entry {
    display:grid; gap:var(--space-1); inline-size:100%; padding:var(--space-3) var(--space-2);
    font:var(--type-body); letter-spacing:var(--tracking-body); text-transform:none;
    text-align:start; white-space:normal; overflow-wrap:anywhere; border:var(--stroke-hairline) solid transparent
}
.ui-notification-time { color:var(--muted); font:var(--type-code); letter-spacing:var(--tracking-code) }
button.ui-notification-entry:hover { background:var(--raised); border-color:var(--card-edge-hover) }
button.ui-notification-entry:active { background:var(--selected); border-color:var(--accent) }
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn NotificationsGallery() -> Element {
    let items = [
        ("ticket", "Today", "14:35", "New reply on ticket 42", true),
        (
            "review",
            "Today",
            "13:12",
            "Case 18 is ready for review",
            true,
        ),
        (
            "appeal",
            "Yesterday",
            "21:09",
            "Appeal 7 was resolved",
            false,
        ),
    ]
    .map(|(id, day, time, summary, unread)| Notification {
        id: id.into(),
        day: day.into(),
        time: time.into(),
        summary: summary.into(),
        unread,
    })
    .to_vec();
    let mut read = items.clone();
    for item in &mut read {
        item.unread = false;
    }
    rsx! {
        h3 { "Notifications" }
        div { class: "ui-row",
            div { class: "ui-stack",
                span { class: "ui-caption", "Compact" }
                NotificationCenter { id: "comms-bell-compact", compact: true, items: items.clone(), on_mark_all_read: |_| {} }
            }
            for (id, state) in [("default", ""), ("hover", "ui-force-hover"), ("focus", "ui-force-focus"), ("active", "ui-force-active")] {
                div { key: "{id}", class: "ui-stack {state}",
                    span { class: "ui-caption", "{id}" }
                    NotificationCenter { id: "comms-bell-{id}", items: items.clone(), on_mark_all_read: |_| {} }
                }
            }
            div { class: "ui-stack",
                span { class: "ui-caption", "Disabled" }
                NotificationCenter { id: "comms-bell-disabled", disabled: true, items: vec![], on_mark_all_read: |_| {} }
            }
        }
        div { class: "gallery-pair",
            NotificationCenter { id: "comms-feed", initial_open: true, items: items.clone(), on_open: |_| {}, on_mark_all_read: |_| {} }
            NotificationCenter { id: "comms-read", initial_open: true, items: read, on_mark_all_read: |_| {} }
            NotificationCenter { id: "comms-marking", initial_open: true, items: vec![items[0].clone()], marking_read: true, on_mark_all_read: |_| {} }
            NotificationCenter { id: "comms-empty-feed", initial_open: true, items: vec![], on_mark_all_read: |_| {} }
            NotificationCenter { id: "comms-loading-feed", initial_open: true, items: vec![], loading: true, on_mark_all_read: |_| {} }
            NotificationCenter { id: "comms-failed-feed", initial_open: true, items: vec![], error: "Reconnect to load case updates.", on_mark_all_read: |_| {} }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn item(id: &str, day: &str, unread: bool) -> Notification {
        Notification {
            id: id.into(),
            day: day.into(),
            time: "15:30".into(),
            summary: format!("Reply <{id}>"),
            unread,
        }
    }

    #[test]
    fn bell_names_the_count_and_groups_interleaved_days_in_first_seen_order() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                NotificationCenter {
                    id: "feed", initial_open: true, on_mark_all_read: |_| {}, on_open: |_| {},
                    items: vec![item("a", "Today", true), item("b", "Yesterday", false), item("c", "Today", true)]
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for cue in [
            "role=\"status\"",
            "aria-live=\"polite\"",
            "2 unread notifications",
            "aria-expanded=\"true\"",
            "aria-controls=\"feed-panel\"",
            "role=\"dialog\"",
            "aria-labelledby=\"feed-title\"",
            "aria-label=\"Close\"",
            "Mark all read",
            "aria-labelledby=\"feed-day-0\"",
            "aria-labelledby=\"feed-day-1\"",
        ] {
            assert!(html.contains(cue), "{cue} missing from {html}");
        }
        let trigger = html
            .split_once("<button ")
            .unwrap()
            .1
            .split_once("</button>")
            .unwrap()
            .0;
        let bell = dioxus::ssr::render_element(rsx! { crate::Icon { glyph: Glyph::Bell } });
        assert!(trigger.contains("id=\"feed-trigger\""));
        assert!(trigger.find(&bell).unwrap() < trigger.find("2 unread notifications").unwrap());
        assert_eq!(html.matches(&bell).count(), 1);
        assert_eq!(html.matches("<ul ").count(), 2);
        assert_eq!(html.matches(">Unread<").count(), 2);
        assert_eq!(
            html.matches("<button class=\"ui-notification-entry\"")
                .count(),
            3
        );
        assert!(html.find("Reply &#60;c&#62;").unwrap() < html.find("Yesterday").unwrap());
    }

    #[test]
    fn compact_bell_keeps_its_accessible_name_and_empty_guidance() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                NotificationCenter { id: "bell", compact: true, initial_open: true, items: vec![],
                    empty_guidance: "No activity yet.", on_mark_all_read: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("aria-label=\"0 unread notifications\""));
        assert!(html.contains("aria-controls=\"bell-panel\""));
        assert!(html.contains("No activity yet."));
        assert!(!html.contains("Replies and case updates"));
    }

    #[test]
    fn collapsed_disabled_and_empty_views_do_not_expose_rows_or_writes() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                NotificationCenter { id: "closed", items: vec![item("a", "Today", true)], on_mark_all_read: |_| {} }
                NotificationCenter { id: "off", items: vec![item("b", "Today", true)], initial_open: true, disabled: true, on_mark_all_read: |_| {} }
                NotificationCenter { id: "empty", items: vec![], initial_open: true, on_mark_all_read: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert_eq!(html.matches("role=\"dialog\"").count(), 1);
        assert!(html.contains("No notifications"));
        assert!(html.contains("0 unread notifications"));
        assert!(!html.contains("Mark all read"));
        assert!(!html.contains("Reply"));
    }
}
