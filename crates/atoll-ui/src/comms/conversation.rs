//! Support transcript. Format times before rendering and keep message bodies literal.

use crate::{
    Avatar, AvatarSize, Button, ButtonVariant, ContextMenu, ControlSize, Glyph, Icon, MenuItem,
    Status, StatusPill, Tag, TagSize, TagTone,
};
use dioxus::prelude::*;

/// Current availability of a participant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresenceState {
    /// Connected to Studio.
    Online,
    /// Connected but idle.
    Away,
    /// Do not interrupt.
    Busy,
    /// Disconnected.
    Offline,
    /// Playing on this visible server.
    InGame(String),
}

/// Availability with a word, a mark and, when playing, the server name.
#[component]
pub fn Presence(state: PresenceState) -> Element {
    let (label, status) = match state {
        PresenceState::Online => ("Online", Status::Healthy),
        PresenceState::Away => ("Away", Status::Degraded),
        PresenceState::Busy => ("Busy", Status::Blocked),
        PresenceState::Offline => ("Offline", Status::Offline),
        PresenceState::InGame(_) => ("In game", Status::Healthy),
    };
    rsx! {
        span { class: "ui-row ui-presence",
            StatusPill { status, label }
            if let PresenceState::InGame(server) = state {
                bdi { "{server}" }
            }
        }
    }
}

/// Mount while a participant is composing. Only the decorative dots animate.
#[component]
pub fn TypingIndicator(author: String) -> Element {
    rsx! {
        div { class: "ui-row ui-typing", role: "status", aria_live: "polite", aria_atomic: "true",
            span { bdi { "{author}" } " is typing" }
            span { class: "ui-typing-dots", aria_hidden: "true", i {} i {} i {} }
        }
    }
}

/// Last confirmed delivery state of one support message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Waiting for the recipient to reconnect.
    Queued,
    /// Awaiting acknowledgement.
    Sending,
    /// Reached the recipient.
    Delivered,
    /// Read receipt received.
    Read,
    /// Delivery did not complete.
    Failed,
}

impl Delivery {
    fn presentation(self) -> (&'static str, Glyph) {
        match self {
            Self::Queued => ("Queued", Glyph::Clock),
            Self::Sending => ("Sending", Glyph::ArrowRight),
            Self::Delivered => ("Delivered", Glyph::Check),
            Self::Read => ("Read", Glyph::Check),
            Self::Failed => ("Failed", Glyph::Warning),
        }
    }
}

/// One toggleable reaction. Use a short, distinct label for each choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaction {
    /// Human-readable name emitted by [`MessageAction::React`].
    pub label: String,
    /// Current total, including the viewer if selected.
    pub count: usize,
    /// Whether this viewer reacted.
    pub selected: bool,
}

/// A single authorized message in a [`crate::ChatThread`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    /// Stable, unique key within the conversation, including across retries.
    pub id: u64,
    /// Localized day label. Adjacent equal days share a separator.
    pub day: String,
    /// Localized time, including zone when ambiguous.
    pub time: String,
    /// Visible sender name.
    pub author: String,
    /// Optional decorative portrait. Falls back to [`Avatar`] initials.
    pub avatar: Option<Element>,
    /// Visible role label, independent of permissions.
    pub role: String,
    /// Category color for the role tag.
    pub tone: TagTone,
    /// Plain text including line breaks.
    pub body: String,
    /// Most recent delivery outcome.
    pub delivery: Delivery,
    /// The sender revised the body after sending.
    pub edited: bool,
    /// Reactions in display order.
    pub reactions: Vec<Reaction>,
}

/// Intent for a particular message. Owners resolve the ID against the
/// current conversation and permission set before acting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageAction {
    /// Start a reply to this message.
    Reply,
    /// Copy the visible plain-text body to the clipboard.
    Copy,
    /// Open report intake.
    Report,
    /// Open case review without applying a sanction.
    Moderate,
    /// Retry this failed delivery with the same stable key.
    Retry,
    /// Toggle a named reaction.
    React(String),
}

/// A single transcript entry. Omit `on_action` for a read-only transcript.
/// The action handler receives the message ID and selected intent. Reserve
/// a document-unique DOM `id` and its descendants for this component.
#[component]
pub fn Message(
    id: String,
    message: ChatMessage,
    on_action: Option<EventHandler<(u64, MessageAction)>>,
    #[props(default)] can_moderate: bool,
    #[props(default)] initial_open: bool,
) -> Element {
    let key = message.id;
    let (delivery, glyph) = message.delivery.presentation();
    let failed = message.delivery == Delivery::Failed;
    rsx! {
        article { class: "ui-message", id: "{id}", aria_labelledby: "{id}-author",
            div { class: "ui-message-avatar",
                if let Some(avatar) = message.avatar {
                    {avatar}
                } else {
                    Avatar { name: message.author.clone(), decorative: true, size: AvatarSize::Small }
                }
            }
            div { class: "ui-stack ui-message-content",
                header { class: "ui-row",
                    strong { id: "{id}-author", bdi { "{message.author}" } }
                    Tag { label: message.role, tone: message.tone, size: TagSize::Small }
                    span { class: "ui-message-time", "{message.time}" }
                    if message.edited { span { class: "ui-caption", "Edited" } }
                    if let Some(handler) = on_action {
                        div { class: "ui-message-actions",
                            MessageMenu {
                                id: "{id}-actions", label: "Actions for {message.author} at {message.time}",
                                can_moderate, initial_open,
                                on_select: move |action| handler.call((key, action))
                            }
                        }
                    }
                }
                p { dir: "auto", "{message.body}" }
                div { class: "ui-row",
                    span { class: "ui-row ui-caption ui-message-delivery", "data-failed": "{failed}",
                        Icon { glyph } "{delivery}"
                    }
                    if failed && let Some(handler) = on_action {
                        Button { label: "Retry delivery", icon: Glyph::Retry, size: ControlSize::Small,
                            variant: ButtonVariant::Secondary,
                            on_press: move |_| handler.call((key, MessageAction::Retry))
                        }
                    }
                    if !message.reactions.is_empty() {
                        div { class: "ui-row ui-reactions", role: "group", aria_label: "Reactions",
                            for reaction in message.reactions {
                                if let Some(handler) = on_action {
                                    Button { key: "{reaction.label}", size: ControlSize::Small,
                                        label: "{reaction.label} · {reaction.count}", pressed: reaction.selected,
                                        on_press: move |_| handler.call((key, MessageAction::React(reaction.label.clone()))),
                                    }
                                } else {
                                    span { class: "ui-caption", "{reaction.label} · {reaction.count}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn MessageMenu(
    id: String,
    label: String,
    can_moderate: bool,
    initial_open: bool,
    on_select: EventHandler<MessageAction>,
) -> Element {
    let mut items = vec![
        MenuItem::new("reply", "Reply").icon(Glyph::Chat),
        MenuItem::new("copy", "Copy").icon(Glyph::Copy),
        MenuItem::new("report", "Report").icon(Glyph::Warning),
    ];
    if can_moderate {
        items.push(MenuItem::new("moderate", "Moderate").icon(Glyph::Shield));
    }
    rsx! {
        ContextMenu { id, label, items, initial_open,
            on_select: move |choice: String| on_select.call(match choice.as_str() {
                "reply" => MessageAction::Reply,
                "copy" => MessageAction::Copy,
                "report" => MessageAction::Report,
                "moderate" if can_moderate => MessageAction::Moderate,
                _ => return,
            })
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-presence { display:inline-flex }
.ui-typing { color:var(--muted) }
.ui-typing-dots { display:inline-flex; gap:var(--space-1); color:var(--accent) }
.ui-typing-dots i { inline-size:var(--space-1h); block-size:var(--space-1h); background:currentColor;
    animation:ui-typing-step calc(4 * var(--motion-base)) steps(1) infinite }
.ui-typing-dots i:nth-child(2) { animation-delay:var(--motion-base) }
.ui-typing-dots i:nth-child(3) { animation-delay:calc(2 * var(--motion-base)) }
@keyframes ui-typing-step { 25%,50% { transform:translateY(calc(-1 * var(--space-1))) } }
@media (prefers-reduced-motion:reduce) { .ui-typing-dots { display:none } }

.ui-message {
    display:grid; grid-template-columns:auto minmax(0,1fr); gap:var(--space-3);
    background:var(--surface); padding:var(--space-3); border:var(--stroke-hairline) solid transparent;
    transition:border-color var(--motion-fast) var(--ease-standard)
}
.ui-message:is(:hover,:focus-within),.ui-preview-hover > .ui-message { border-color:var(--card-edge-hover) }
.ui-message-content { gap:var(--space-2) }
.ui-message-content p { white-space:pre-wrap; overflow-wrap:anywhere; max-inline-size:65ch }
.ui-message-time { font:var(--type-code); color:var(--muted) }
.ui-message-delivery { gap:var(--space-1) }
.ui-message-delivery[data-failed=true] { color:var(--danger) }
.ui-message-actions,.ui-reactions { margin-inline-start:auto }
.ui-message-actions .ui-menu-trigger { padding:0; inline-size:max(var(--ui-target),var(--size-md)); min-inline-size:var(--ui-target) }
.ui-message-actions .ui-menu-trigger .ui-btn-text {
    position:absolute; inline-size:1px; block-size:1px; clip-path:inset(50%); overflow:hidden
}
@media (hover:hover) and (pointer:fine) {
    .ui-message:not(:hover,:focus-within,.ui-preview-hover > *,.ui-preview-focus > *,.ui-preview-press > *)
    .ui-menu-trigger[aria-expanded=false] { opacity:0 }
}
.ui-preview-focus > .ui-message .ui-menu-trigger { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-preview-press > .ui-message .ui-menu-trigger { background:var(--selected); border-color:var(--accent) }
@media (width < 480px) {
    .ui-message { gap:var(--space-2); padding:var(--space-2) }
    .ui-message-actions { margin-inline-start:0 }
}
"#;
