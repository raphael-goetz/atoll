//! Support desk views. The owner supplies authorized tickets and handles intents.

use crate::{
    Avatar, AvatarSize, Button, Card, Checkbox, Choice, ComboBox, ControlSize, EmptyKind,
    EmptyState, Glyph, Icon, ReadState, Select, Spinner, Status, StatusPill, Tag, TagSize, TagTone,
    focus_id,
};
use dioxus::prelude::*;
use std::collections::BTreeMap;

/// Format a signed number of seconds until a response is due. Hours do not
/// wrap at midnight, and a past deadline stays distinct from a missing one.
pub fn format_sla(seconds: i64) -> String {
    if seconds == 0 {
        return "Due now".into();
    }
    let label = if seconds < 0 { "Overdue by" } else { "Due in" };
    let n = seconds.unsigned_abs();
    format!("{label} {:02}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
}

/// The urgency supplied by the desk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TicketPriority {
    /// Can wait for other work.
    Low,
    /// Standard queue.
    Normal,
    /// Needs early attention.
    High,
    /// Needs immediate attention.
    Urgent,
}

impl TicketPriority {
    const ALL: [Self; 4] = [Self::Low, Self::Normal, Self::High, Self::Urgent];

    fn presentation(self) -> (&'static str, TagTone) {
        match self {
            Self::Low => ("Low", TagTone::Neutral),
            Self::Normal => ("Normal", TagTone::Blue),
            Self::High => ("High", TagTone::Amber),
            Self::Urgent => ("Urgent", TagTone::Red),
        }
    }
}

/// Current state of a support conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TicketStatus {
    /// New or reopened request.
    Open,
    /// Waiting for an agent to respond.
    AwaitingStaff,
    /// Waiting for the requester to respond.
    AwaitingPlayer,
    /// Requires specialist review.
    Escalated,
    /// A solution was offered.
    Resolved,
    /// Conversation ended.
    Closed,
}

impl TicketStatus {
    const ALL: [Self; 6] = [
        Self::Open,
        Self::AwaitingStaff,
        Self::AwaitingPlayer,
        Self::Escalated,
        Self::Resolved,
        Self::Closed,
    ];

    fn presentation(self) -> (&'static str, Status) {
        match self {
            Self::Open => ("Open", Status::Unknown),
            Self::AwaitingStaff => ("Awaiting staff", Status::Starting),
            Self::AwaitingPlayer => ("Awaiting player", Status::Starting),
            Self::Escalated => ("Escalated", Status::Degraded),
            Self::Resolved => ("Resolved", Status::Saved),
            Self::Closed => ("Closed", Status::Offline),
        }
    }
}

/// An authorized staff identity. Filter by ID even if names coincide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketAssignee {
    /// Stable nonempty staff reference.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Optional trusted portrait source.
    pub avatar: Option<String>,
}

/// A queue entry with owner-controlled selection and deadline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    /// Stable, displayable ticket reference.
    pub id: String,
    /// Short description of the request.
    pub subject: String,
    /// Requester's display name.
    pub requester: String,
    /// Queue priority.
    pub priority: TicketPriority,
    /// Last confirmed workflow state.
    pub status: TicketStatus,
    /// Current staff member, if claimed.
    pub assignee: Option<TicketAssignee>,
    /// Remaining seconds from the owner's clock. Negative means overdue.
    pub sla_seconds: Option<i64>,
    /// Whether this entry is checked for bulk operations.
    pub selected: bool,
}

/// A ticket summary. Use the optional action slot for queue controls.
#[component]
pub fn TicketCard(ticket: Ticket, action: Option<Element>) -> Element {
    let (priority, tone) = ticket.priority.presentation();
    let (label, status) = ticket.status.presentation();
    rsx! {
        div { class: "ui-ticket-card", "data-selected": "{ticket.selected}",
            Card {
                title: ticket.subject, action,
                tag: rsx! {
                    div { class: "ui-row",
                        Tag { label: "{priority} priority", tone, size: TagSize::Small }
                        StatusPill { status, label }
                        code { "{ticket.id}" }
                        if let Some(seconds) = ticket.sla_seconds {
                            span { class: "ui-sla", role: "timer", aria_label: "Response SLA",
                                "data-overdue": "{seconds < 0}",
                                Icon { glyph: Glyph::Clock }
                                {format_sla(seconds)}
                            }
                        } else {
                            span { class: "ui-caption ui-sla-paused", "No active SLA" }
                        }
                    }
                },
                div { class: "ui-row ui-ticket-people",
                    span { class: "ui-row", span { class: "ui-caption", "From" } "{ticket.requester}" }
                    if let Some(staff) = ticket.assignee {
                        span { class: "ui-row",
                            span { class: "ui-caption", "Assigned to" }
                            Avatar { name: staff.name.clone(), src: staff.avatar, size: AvatarSize::Small, decorative: true }
                            "{staff.name}"
                        }
                    } else {
                        span { class: "ui-caption", "Unassigned" }
                    }
                }
            }
        }
    }
}

/// Inbox events carry stable ticket references. The owner applies selection
/// changes and reviews permitted bulk operations before dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TicketIntent {
    /// Open a conversation.
    Open(String),
    /// Change one ticket or all visible tickets.
    Select {
        /// References in display order.
        ids: Vec<String>,
        /// New checked state.
        selected: bool,
    },
    /// Request a permitted action on the visible selection.
    Bulk {
        /// Key of the chosen operation.
        action: String,
        /// Selected references in display order.
        ids: Vec<String>,
    },
    /// Refresh the inbox.
    Retry,
}

#[derive(Clone, Default, PartialEq)]
struct Filters {
    status: String,
    priority: String,
    assignee: String,
}

impl Filters {
    fn matches(&self, ticket: &Ticket) -> bool {
        (self.status.is_empty() || self.status == ticket.status.presentation().0)
            && (self.priority.is_empty() || self.priority == ticket.priority.presentation().0)
            && match self.assignee.as_str() {
                "" => true,
                "unassigned" => ticket.assignee.is_none(),
                key => ticket
                    .assignee
                    .as_ref()
                    .is_some_and(|staff| key.strip_prefix("staff-") == Some(staff.id.as_str())),
            }
    }
}

fn choices(all: &str, labels: &[&str]) -> Vec<Choice> {
    std::iter::once(Choice::new("", all))
        .chain(labels.iter().map(|&name| Choice::new(name, name)))
        .collect()
}

fn destination(key: Key, index: usize, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    match key {
        Key::ArrowUp => Some(index.saturating_sub(1)),
        Key::ArrowDown => Some((index + 1).min(last)),
        Key::Home => Some(0),
        Key::End => Some(last),
        _ => None,
    }
}

fn navigate(event: KeyboardEvent, prefix: &str, index: usize, count: usize) {
    if event.is_composing() || !event.default_action_enabled() || !event.modifiers().is_empty() {
        return;
    }
    let Some(target) = destination(event.key(), index, count) else {
        return;
    };
    event.prevent_default();
    event.stop_propagation();
    focus_id(&format!("{prefix}-{target}"));
}

/// Locally filter an authorized ticket list. Up, Down, Home and End move
/// between equivalent controls. Only visible tickets participate in bulk
/// intents. Supply a document-unique ID and allowed actions with stable keys.
#[component]
pub fn TicketInbox(
    id: String,
    tickets: ReadState<Vec<Ticket>>,
    bulk_actions: Vec<Choice>,
    on_intent: EventHandler<TicketIntent>,
) -> Element {
    let mut filters = use_signal(Filters::default);
    let list = match &tickets {
        ReadState::Ready(list) | ReadState::Stale { data: list, .. } => list.as_slice(),
        _ => &[],
    };
    let mut staff = choices("All assignees", &[]);
    staff.push(Choice::new("unassigned", "Unassigned"));
    let names = list
        .iter()
        .filter_map(|t| t.assignee.as_ref())
        .map(|s| (&s.id, &s.name))
        .collect::<BTreeMap<_, _>>();
    staff.extend(
        names
            .into_iter()
            .map(|(key, name)| Choice::new(format!("staff-{key}"), name)),
    );
    let filter = filters();
    if !staff.iter().any(|choice| choice.id == filter.assignee) {
        staff.push(Choice::new(&filter.assignee, "Former assignee"));
    }
    let visible = list
        .iter()
        .filter(|t| filter.matches(t))
        .collect::<Vec<_>>();
    let count = visible.len();
    let ids = visible.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    let selected = visible
        .iter()
        .filter(|t| t.selected)
        .map(|t| t.id.clone())
        .collect::<Vec<_>>();
    let stale = matches!(tickets, ReadState::Stale { .. });
    let retry = move |_| on_intent.call(TicketIntent::Retry);
    let reset_id = format!("{id}-status");
    rsx! {
        section { class: "ui-ticket-inbox ui-stack", aria_label: "Ticket inbox",
            if !list.is_empty() {
                div { class: "ui-ticket-filters", role: "group", aria_label: "Filter tickets",
                    Select {
                        id: "{id}-status", label: "Status", value: filter.status,
                        options: choices("All statuses", &TicketStatus::ALL.map(|s| s.presentation().0)),
                        on_select: move |s| filters.write().status = s,
                    }
                    Select {
                        id: "{id}-priority", label: "Priority", value: filter.priority,
                        options: choices("All priorities", &TicketPriority::ALL.map(|p| p.presentation().0)),
                        on_select: move |s| filters.write().priority = s,
                    }
                    Select {
                        id: "{id}-staff", label: "Assignee", value: filter.assignee, options: staff,
                        on_select: move |s| filters.write().assignee = s,
                    }
                }
            }
            if let ReadState::Stale { last_updated, .. } = &tickets {
                div { class: "ui-row",
                    StatusPill { status: Status::Stale }
                    span { role: "status", "Last updated {last_updated}. Refresh to apply bulk actions." }
                    Button { label: "Retry", on_press: retry }
                }
            }
            if matches!(tickets, ReadState::Loading) {
                Spinner { label: "Loading tickets" }
            } else if let ReadState::Failed { message } = &tickets {
                EmptyState { kind: EmptyKind::Unavailable, title: "Tickets unavailable",
                    guidance: message.clone(), compact: true, action: rsx! { Button { label: "Retry", on_press: retry } } }
            } else if list.is_empty() {
                EmptyState { kind: EmptyKind::FirstUse, title: "Inbox clear", compact: true,
                    guidance: "New requests will appear here." }
            } else if count == 0 {
                EmptyState { kind: EmptyKind::NoMatches, title: "No matching tickets", compact: true,
                    guidance: "Try a different status, priority or assignee.",
                    action: rsx! { Button { label: "Clear filters", on_press: move |_| {
                        filters.set(Filters::default());
                        focus_id(&reset_id);
                    } } }
                }
            } else {
                div { class: "ui-row ui-ticket-bulk",
                    Checkbox { id: "{id}-all", label: "Select all shown",
                        checked: selected.len() == count, indeterminate: !selected.is_empty() && selected.len() < count,
                        on_toggle: move |selected| on_intent.call(TicketIntent::Select { ids: ids.clone(), selected }),
                    }
                    span { class: "ui-caption", role: "status", "{selected.len()} of {count} selected" }
                    if !selected.is_empty() && !bulk_actions.is_empty() {
                        div { class: "ui-row", role: "group", aria_label: "Bulk actions",
                            for action in bulk_actions {
                                Button {
                                    key: "{action.id}", label: action.label, disabled: stale || action.disabled,
                                    size: ControlSize::Small,
                                    on_press: {
                                        let ids = selected.clone();
                                        move |_| on_intent.call(TicketIntent::Bulk { action: action.id.clone(), ids: ids.clone() })
                                    }
                                }
                            }
                        }
                    }
                }
                ul { class: "ui-stack ui-ticket-list", role: "list", aria_label: "Support tickets",
                    for (index, ticket) in visible.into_iter().enumerate() {
                        li { key: "{ticket.id}",
                            TicketCard { ticket: ticket.clone(), action: rsx! {
                                div { class: "ui-row",
                                    div { onkeydown: {
                                        let prefix = format!("{id}-check");
                                        move |e| navigate(e, &prefix, index, count)
                                    },
                                        Checkbox { id: "{id}-check-{index}", label: "Select {ticket.id}", checked: ticket.selected,
                                            on_toggle: {
                                                let key = ticket.id.clone();
                                                move |selected| on_intent.call(TicketIntent::Select { ids: vec![key.clone()], selected })
                                            }
                                        }
                                    }
                                    div { onkeydown: {
                                        let prefix = format!("{id}-open");
                                        move |e| navigate(e, &prefix, index, count)
                                    },
                                        Button { id: "{id}-open-{index}", label: "Open ticket {ticket.id} · {ticket.subject}",
                                            icon: Glyph::ArrowRight, icon_only: true, size: ControlSize::Small,
                                            on_press: {
                                                let key = ticket.id.clone();
                                                move |_| on_intent.call(TicketIntent::Open(key.clone()))
                                            }
                                        }
                                    }
                                }
                            } }
                        }
                    }
                }
            }
        }
    }
}

/// A plain-text reply template. Picking one should edit a draft without sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CannedReply {
    /// Unique HTML ID-safe template key.
    pub id: String,
    /// Short name for the template.
    pub title: String,
    /// Text the agent can review before sending.
    pub body: String,
}

/// Search by title or body with the shared keyboard-accessible combobox.
/// The owner receives the template ID and controls the composer draft.
#[component]
pub fn CannedReplies(
    id: String,
    replies: ReadState<Vec<CannedReply>>,
    on_pick: EventHandler<String>,
    on_retry: EventHandler<()>,
    #[props(default)] disabled: bool,
    #[props(default)] initially_open: bool,
) -> Element {
    let options = |items: Vec<CannedReply>| {
        items
            .into_iter()
            .map(|r| Choice::new(r.id, format!("{} · {}", r.title, r.body)))
            .collect()
    };
    let options = match replies {
        ReadState::Loading => ReadState::Loading,
        ReadState::Empty => ReadState::Empty,
        ReadState::Ready(items) => ReadState::Ready(options(items)),
        ReadState::Stale { data, last_updated } => ReadState::Stale {
            data: options(data),
            last_updated,
        },
        ReadState::Failed { message } => ReadState::Failed { message },
    };
    rsx! {
        div { class: "ui-canned-replies",
            ComboBox { id, label: "Saved replies", options, on_select: on_pick, on_retry, disabled, initially_open,
                hint: "Search by title or text. Choose a reply to add it to the draft." }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-ticket-list { padding:0; margin:0; list-style:none }
.ui-ticket-filters { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr)); gap:var(--space-3) }
.ui-ticket-bulk { gap:var(--space-4); background:var(--canvas-band); padding:var(--space-3) var(--space-4) }
.ui-ticket-bulk > [role=group],.ui-sla,.ui-sla-paused { margin-inline-start:auto }
.ui-ticket-card[data-selected=true] > .ui-card { border-color:var(--accent); background:var(--selected) }
.ui-preview-hover > .ui-ticket-card > .ui-card { border-color:var(--card-edge-hover) }
.ui-preview-press > .ui-ticket-card > .ui-card { border-color:var(--text) }
.ui-ticket-card code { color:var(--muted) }
.ui-ticket-people { justify-content:space-between; border-block-start:var(--stroke-hairline) solid var(--border); padding-block-start:var(--space-3) }
.ui-sla { display:inline-flex; gap:var(--space-2); align-items:center; font:var(--type-code); letter-spacing:var(--tracking-code) }
.ui-sla[data-overdue=true] { color:var(--danger) }
.ui-canned-replies [role=option] { white-space:pre-wrap; overflow-wrap:anywhere }
"#;

#[cfg(any(test, feature = "gallery"))]
fn example_ticket(
    id: &str,
    subject: &str,
    priority: TicketPriority,
    status: TicketStatus,
) -> Ticket {
    Ticket {
        id: id.into(),
        subject: subject.into(),
        requester: "Reef Scout".into(),
        priority,
        status,
        assignee: Some(TicketAssignee {
            id: "guide".into(),
            name: "Bay Guide".into(),
            avatar: None,
        }),
        sla_seconds: None,
        selected: false,
    }
}

#[cfg(feature = "gallery")]
#[component]
pub(super) fn DeskGallery() -> Element {
    use TicketPriority::*;
    use TicketStatus::*;

    let tickets = vec![
        Ticket {
            selected: true,
            assignee: None,
            sla_seconds: Some(-164),
            ..example_ticket("T-218", "Fell through the pier after joining", Urgent, Open)
        },
        Ticket {
            selected: true,
            requester: "Tide Runner".into(),
            sla_seconds: Some(498),
            ..example_ticket(
                "T-217",
                "Race reward missing after a transfer",
                High,
                AwaitingStaff,
            )
        },
        Ticket {
            requester: "Coast Watch".into(),
            sla_seconds: Some(3628),
            ..example_ticket("T-216", "Can I move my home point?", Normal, AwaitingPlayer)
        },
    ];
    let replies = vec![
        CannedReply {
            id: "route".into(),
            title: "Check route".into(),
            body: "Which lobby were you in when you joined the race?".into(),
        },
        CannedReply {
            id: "reward".into(),
            title: "Check reward".into(),
            body: "I’ll check the race results. You can keep playing while I look.".into(),
        },
    ];
    rsx! {
        h3 { "Support desk" }
        TicketInbox { id: "desk-queue", tickets: ReadState::Ready(tickets),
            bulk_actions: vec![Choice::new("claim", "Assign to me"), Choice::new("escalate", "Escalate")],
            on_intent: |_| {},
        }
        div { class: "ui-control-grid",
            for (preview, caption, ticket) in [
                ("ui-preview-hover", "Hover", Ticket { sla_seconds: Some(0), ..example_ticket("T-215", "Lost island access", High, Escalated) }),
                ("ui-preview-focus", "Keyboard focus", example_ticket("T-214", "Found the entrance", Low, Resolved)),
                ("ui-preview-press", "Pressed", example_ticket("T-213", "Restored a build", Normal, Closed)),
            ] {
                div { class: "ui-stack {preview}",
                    span { class: "ui-caption", "{caption}" }
                    TicketCard { ticket, action: rsx! { div { class: "{preview}", Button { label: "View ticket" } } } }
                }
            }
        }
        div { class: "gallery-pair",
            TicketInbox { id: "desk-stale", tickets: ReadState::Stale {
                data: vec![Ticket { selected: true, ..example_ticket("T-212", "Portal blocked", Normal, Open) }],
                last_updated: "16:04 UTC".into(),
            }, bulk_actions: vec![Choice::new("claim", "Assign to me")], on_intent: |_| {} }
            div { class: "ui-stack",
                TicketInbox { id: "desk-loading", tickets: ReadState::Loading, bulk_actions: vec![], on_intent: |_| {} }
                TicketInbox { id: "desk-empty", tickets: ReadState::Empty, bulk_actions: vec![], on_intent: |_| {} }
                TicketInbox { id: "desk-error", tickets: ReadState::Failed { message: "Reconnect and try again.".into() },
                    bulk_actions: vec![], on_intent: |_| {} }
            }
        }
        h4 { "Reply picker" }
        div { class: "ui-control-samples ui-control-grid",
            for (key, preview, state, open) in [
                ("default", "", ReadState::Ready(replies.clone()), false),
                ("hover", "ui-preview-hover", ReadState::Ready(replies.clone()), false),
                ("focus", "ui-preview-focus", ReadState::Ready(replies.clone()), false),
                ("press", "ui-preview-press", ReadState::Ready(replies.clone()), true),
                ("disabled", "", ReadState::Ready(replies), false),
                ("loading", "", ReadState::Loading, false),
                ("empty", "", ReadState::Empty, true),
                ("error", "", ReadState::Failed { message: "Could not load replies.".into() }, false),
            ] {
                div { class: "ui-stack {preview}",
                    span { class: "ui-caption", "{key}" }
                    CannedReplies { id: "desk-replies-{key}", replies: state, initially_open: open,
                        disabled: key == "disabled", on_pick: |_| {}, on_retry: |_| {} }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_deadlines_keep_their_sign_and_total_hours() {
        assert_eq!(format_sla(0), "Due now");
        assert_eq!(format_sla(1), "Due in 00:00:01");
        assert_eq!(format_sla(-1), "Overdue by 00:00:01");
        assert_eq!(format_sla(90_061), "Due in 25:01:01");
        assert_eq!(format_sla(i64::MIN), "Overdue by 2562047788015215:30:08");
    }

    #[test]
    fn navigation_stays_in_the_visible_queue_and_leaves_activation_to_controls() {
        assert_eq!(destination(Key::ArrowUp, 0, 3), Some(0));
        assert_eq!(destination(Key::ArrowDown, 1, 3), Some(2));
        assert_eq!(destination(Key::ArrowDown, 2, 3), Some(2));
        assert_eq!(destination(Key::Home, 2, 3), Some(0));
        assert_eq!(destination(Key::End, 0, 3), Some(2));
        assert_eq!(destination(Key::End, 0, 0), None);
        assert_eq!(destination(Key::Enter, 0, 3), None);
        assert_eq!(destination(Key::Tab, 1, 3), None);
    }

    #[test]
    fn filters_combine_and_assignees_use_stable_references() {
        let mut ticket = example_ticket("T-1", "Pier", TicketPriority::Normal, TicketStatus::Open);
        let mut filters = Filters::default();
        assert!(filters.matches(&ticket));
        filters.status = "Open".into();
        filters.priority = "Normal".into();
        filters.assignee = "staff-guide".into();
        assert!(filters.matches(&ticket));
        filters.priority = "Low".into();
        assert!(!filters.matches(&ticket));
        filters.priority.clear();
        filters.status = "Closed".into();
        assert!(!filters.matches(&ticket));
        filters.status.clear();
        filters.assignee = "unassigned".into();
        assert!(!filters.matches(&ticket));
        ticket.assignee = None;
        assert!(filters.matches(&ticket));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn queue_labels_actions_and_announces_partial_selection_without_live_ticks() {
        let html = super::super::render(|| {
            rsx! {
                TicketInbox {
                    id: "queue",
                    tickets: ReadState::Ready(vec![
                        Ticket { selected: true, sla_seconds: Some(-62),
                            ..example_ticket("T-1", "Pier", TicketPriority::Urgent, TicketStatus::Open) },
                        example_ticket("T-2", "Map", TicketPriority::Low, TicketStatus::Resolved)
                    ]),
                    bulk_actions: vec![Choice::new("claim", "Assign to me")], on_intent: |_| {},
                }
                CannedReplies {
                    id: "replies", initially_open: true, on_pick: |_| {}, on_retry: |_| {},
                    replies: ReadState::Ready(vec![CannedReply { id: "pier".into(), title: "Location".into(),
                        body: "Which pier?".into() }]),
                }
            }
        });
        for text in [
            "ui-ticket-inbox",
            "ui-ticket-card",
            "ui-canned-replies",
            "ui-tag-red",
            "role=\"timer\"",
            "Overdue by 00:01:02",
            "No active SLA",
            "aria-checked=\"mixed\"",
            "aria-label=\"Bulk actions\"",
            "aria-label=\"Open ticket T-1 · Pier\"",
            "for=\"queue-status\"",
            "for=\"queue-priority\"",
            "for=\"queue-staff\"",
            "id=\"queue-open-0\"",
            "id=\"queue-open-1\"",
            "id=\"queue-check-0\"",
            "for=\"queue-check-0\"",
            "role=\"combobox\"",
            "aria-controls=\"replies-options\"",
            "id=\"replies-options\"",
            "Location · Which pier?",
        ] {
            assert!(html.contains(text), "missing {text}");
        }
    }
}
