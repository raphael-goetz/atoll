use super::{ChatMessage, Message, MessageAction};
use crate::{
    Alert, AlertTone, Button, ButtonVariant, ControlSize, EmptyKind, EmptyState, Glyph, Spinner,
    Toolbar, ToolbarAction, ToolbarPriority, focus_id,
};
use dioxus::prelude::*;

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

fn follow(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(view) = element(_id) {
        view.set_scroll_top(view.scroll_height());
    }
}

// Measure relative to the scroll content. Prepending can remove the previous
// first row's day label, and new replies may arrive during the same render.
#[cfg(target_arch = "wasm32")]
fn offset(view: &web_sys::Element, id: &str, key: u64) -> Option<f64> {
    let row = element(&format!("{id}-msg-{key}"))?;
    Some(
        row.get_bounding_client_rect().top() - view.get_bounding_client_rect().top()
            + f64::from(view.scroll_top()),
    )
}

fn use_scroll_position(id: &str, first: Option<u64>, last: Option<u64>, paused: bool) {
    #[cfg(target_arch = "wasm32")]
    let mut anchor = use_signal(|| None::<(u64, f64)>);
    use_effect(use_reactive(
        (&id.to_owned(), &first, &last, &paused),
        move |(id, _first, _, paused)| {
            if !paused {
                follow(&id);
            }
            #[cfg(target_arch = "wasm32")]
            if let Some(view) = element(&id) {
                if paused
                    && let Some((key, before)) = *anchor.peek()
                    && Some(key) != _first
                    && let Some(after) = offset(&view, &id, key)
                {
                    view.set_scroll_top(
                        view.scroll_top()
                            .saturating_add((after - before).round() as i32),
                    );
                }
                anchor.set(_first.and_then(|key| Some((key, offset(&view, &id, key)?))));
            }
        },
    ));
}

/// A bounded, keyboard-scrollable transcript in oldest-first order. Key the
/// component by ticket. Reserve its `id` and suffixed IDs for the log and menu
/// controls. Omit `on_load_older` once the start of history is reached.
/// `first_unread` is the stable key of the first unread entry in this window.
/// Scrolling up pauses following and announcements until Jump to latest.
#[component]
pub fn ChatThread(
    id: String,
    label: String,
    messages: Vec<ChatMessage>,
    first_unread: Option<u64>,
    on_load_older: Option<EventHandler<()>>,
    on_jump: Option<EventHandler<()>>,
    on_action: Option<EventHandler<(u64, MessageAction)>>,
    #[props(default)] can_moderate: bool,
    #[props(default)] loading: bool,
    error: Option<String>,
    #[props(default)] initially_paused: bool,
) -> Element {
    let first = messages.first().map(|message| message.id);
    let last = messages.last().map(|message| message.id);
    let mut paused = use_signal(|| initially_paused);
    let mut previous_top = use_signal(|| 0.0);
    let stopped = paused();
    use_scroll_position(&id, first, last, stopped);
    let unread = messages.iter().position(|m| Some(m.id) == first_unread);
    let resize = {
        let id = id.clone();
        move |_| {
            if !paused() {
                follow(&id);
            }
        }
    };
    let failed = error.is_some();
    let jump_target = id.clone();
    let mut actions = Vec::new();
    if !stopped {
        let target = id.clone();
        actions.push(
            ToolbarAction::new("Pause following", ToolbarPriority::Secondary, move || {
                paused.set(true);
                focus_id(&target);
            })
            .icon(Glyph::Pause)
            .variant(ButtonVariant::Ghost)
            .controls(&id),
        );
    }
    actions.push(
        ToolbarAction::new("Jump to latest", ToolbarPriority::Primary, move || {
            paused.set(false);
            focus_id(&jump_target);
            follow(&jump_target);
            if let Some(jump) = on_jump {
                jump.call(());
            }
        })
        .icon(Glyph::ArrowDown)
        .variant(ButtonVariant::Secondary)
        .controls(&id),
    );
    rsx! {
        div { class: "ui-thread ui-stack",
            if let Some(load) = on_load_older {
                div { class: "ui-row ui-thread-history",
                    Button {
                        label: if failed { "Retry history" } else { "Load older" },
                        size: ControlSize::Small, icon: Glyph::ArrowUp, controls: id.clone(),
                        pending: loading.then(|| "Loading history".to_owned()),
                        on_press: move |_| {
                            paused.set(true);
                            load.call(());
                        }
                    }
                }
            }
            if let Some(error) = error {
                Alert { title: "History unavailable", tone: AlertTone::Danger, body: error }
            } else if loading && messages.is_empty() {
                Spinner { label: "Loading messages" }
            } else if messages.is_empty() {
                EmptyState { kind: EmptyKind::FirstUse, title: "No messages yet",
                    guidance: "Send a reply to start this conversation.", compact: true }
            }
            div {
                id: "{id}", class: "ui-thread-log", role: "log", tabindex: "0", aria_label: "{label}",
                aria_live: if stopped { "off" } else { "polite" }, aria_relevant: "additions",
                aria_atomic: "false", aria_busy: loading.then_some("true"),
                onscroll: move |event| {
                    let top = event.scroll_top();
                    if top < *previous_top.peek() && top + f64::from(event.client_height()) + 1.0 < f64::from(event.scroll_height()) {
                        paused.set(true);
                    }
                    previous_top.set(top);
                },
                onselectstart: move |_| paused.set(true),
                onresize: resize.clone(),
                div { onresize: resize,
                    for (i, message) in messages.iter().enumerate() {
                        div { key: "{message.id}",
                            if i == 0 || messages[i - 1].day != message.day {
                                div { class: "ui-thread-day ui-caption", role: "separator", aria_label: "{message.day}", "{message.day}" }
                            }
                            if unread == Some(i) {
                                div { class: "ui-thread-day ui-thread-unread ui-caption", role: "separator",
                                    aria_label: "Unread messages", "Unread messages" }
                            }
                            Message { id: "{id}-msg-{message.id}", message: message.clone(), on_action, can_moderate }
                        }
                    }
                }
            }
            if !messages.is_empty() {
                div { class: "ui-row ui-thread-tools",
                    if let Some(index) = unread {
                        span { class: "ui-caption", "{messages.len() - index} unread" }
                    }
                    if stopped {
                        span { class: "ui-caption", "Following paused" }
                    }
                    Toolbar { label: "{label} updates", actions }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-thread { background:var(--surface); border:var(--stroke-hairline) solid var(--card-edge); gap:0 }
.ui-thread-log { overflow:auto; position:relative; overflow-anchor:none; max-block-size:min(36rem,60dvh); padding:var(--space-1); scroll-padding:var(--space-2) }
.ui-thread-log:empty { padding:0 }
.ui-thread-history { justify-content:center; padding:var(--space-3) }
.ui-thread-day { display:flex; align-items:center; gap:var(--space-3); padding:var(--space-2) var(--space-3) }
.ui-thread-day::before,.ui-thread-day::after { content:""; flex:1; border-block-start:var(--stroke-hairline) solid var(--border) }
.ui-thread-unread { color:var(--accent) }
.ui-thread-unread::before,.ui-thread-unread::after { border-color:currentColor }
.ui-thread-tools { padding:var(--space-3) var(--space-4); border-block-start:var(--stroke-hairline) solid var(--border) }
.ui-thread-tools > .ui-toolbar { flex:1 1 16rem; justify-content:flex-end }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{
        Delivery, Presence, PresenceState, Reaction, TagTone, TypingIndicator, comms::render,
    };

    fn entry(id: u64, day: &str) -> ChatMessage {
        ChatMessage {
            id,
            day: day.into(),
            author: "Reef Scout".into(),
            avatar: None,
            role: "Player".into(),
            tone: TagTone::Green,
            time: "15:31 UTC".into(),
            body: "§a<message>\nSecond line".into(),
            edited: true,
            delivery: Delivery::Delivered,
            reactions: vec![Reaction {
                label: "Thanks".into(),
                count: 2,
                selected: true,
            }],
        }
    }

    #[test]
    fn labelled_polite_log_groups_adjacent_days_and_marks_the_first_unread() {
        let html = render(|| {
            rsx! {
                ChatThread {
                    id: "history", label: "Medal request", on_load_older: |_| {}, on_action: |_| {},
                    first_unread: 81, messages: vec![entry(75, "Monday"), entry(81, "Tuesday"), entry(93, "Tuesday")],
                }
                TypingIndicator { author: "Reef Scout" }
                Presence { state: PresenceState::InGame("Fog Bank".into()) }
            }
        });
        for part in [
            "role=\"log\"",
            "aria-label=\"Medal request\"",
            "aria-live=\"polite\"",
            "aria-relevant=\"additions\"",
            "aria-atomic=\"false\"",
            "aria-controls=\"history\"",
            "aria-label=\"Unread messages\"",
            "2 unread",
            "Load older",
            "Jump to latest",
            "role=\"toolbar\" aria-label=\"Medal request updates\"",
            "aria-label=\"More for Medal request updates\"",
            "ui-avatar",
            "ui-tag-green",
            "Edited",
            "Delivered",
            "role=\"status\"",
            "ui-typing-dots",
            "is typing",
            "In game",
            "Fog Bank",
            "aria-pressed=\"true\"",
            "§a&#60;message&#62;\nSecond line",
            "aria-label=\"Reactions\"",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
        assert_eq!(html.matches("role=\"separator\"").count(), 3);
        assert_eq!(html.matches("<article ").count(), 3);
        let divider = html.find("ui-thread-unread").unwrap();
        assert!(html.find("id=\"history-msg-75\"").unwrap() < divider);
        assert!(html.find("id=\"history-msg-81\"").unwrap() > divider);
        assert!(!html.contains("<message>") && !html.contains("ui-chat-color"));
    }

    #[test]
    fn message_menu_names_all_actions_and_scopes_moderation() {
        let html = render(|| {
            rsx! {
                Message { id: "staff", message: entry(3, "Monday"), on_action: |_| {}, initial_open: true, can_moderate: true }
                Message { id: "player", message: entry(4, "Monday"), on_action: |_| {}, initial_open: true }
            }
        });
        assert_eq!(html.matches("role=\"menu\"").count(), 2);
        for action in ["Reply", "Copy", "Report"] {
            assert_eq!(html.matches(&format!("aria-label=\"{action}\"")).count(), 2);
        }
        assert_eq!(html.matches("aria-label=\"Moderate\"").count(), 1);
        assert!(html.contains("Actions for Reef Scout at 15:31 UTC"));
        assert!(html.contains("aria-labelledby=\"staff-actions-trigger\""));
        assert!(html.contains("aria-controls=\"staff-actions-menu\""));
    }

    #[test]
    fn paused_history_stays_readable_without_live_announcements_or_unavailable_actions() {
        let html = render(|| {
            rsx! {
                ChatThread {
                    id: "paused", label: "Request", messages: vec![entry(4, "Today")],
                    initially_paused: true, loading: true,
                }
            }
        });
        assert!(html.contains("aria-live=\"off\""));
        assert!(html.contains("aria-busy=\"true\""));
        assert!(html.contains("Following paused"));
        assert!(html.contains("Jump to latest"));
        assert!(!html.contains("ui-menu-trigger"));
        assert!(!html.contains("ui-thread-unread"));
    }
}
