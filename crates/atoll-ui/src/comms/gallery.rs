use super::{
    desk::DeskGallery, moderation::ModerationGallery, notifications::NotificationsGallery, *,
};
use crate::{Button, ButtonVariant, Card, ControlSize, Glyph, IslandMark, Tag, TagTone};
use dioxus::prelude::*;

fn sample(id: u64, time: &str, body: &str, delivery: Delivery) -> ChatMessage {
    ChatMessage {
        id,
        day: "Today".into(),
        author: "Bay Guide".into(),
        role: "Support".into(),
        tone: TagTone::Blue,
        body: body.into(),
        time: time.into(),
        delivery,
        edited: false,
        avatar: None,
        reactions: vec![],
    }
}

fn transcript() -> Vec<ChatMessage> {
    let player = |id, time, body| ChatMessage {
        author: "Tide Runner".into(),
        role: "Player".into(),
        tone: TagTone::Green,
        ..sample(id, time, body, Delivery::Delivered)
    };
    vec![
        ChatMessage {
            day: "Yesterday".into(),
            ..player(
                1,
                "19:48",
                "I finished the race, but my medal never arrived.",
            )
        },
        ChatMessage {
            edited: true,
            reactions: vec![
                Reaction {
                    label: "Thanks".into(),
                    count: 1,
                    selected: true,
                },
                Reaction {
                    label: "Helpful".into(),
                    count: 2,
                    selected: false,
                },
            ],
            ..sample(
                2,
                "09:12",
                "I can check the finish times. Which course did you run?",
                Delivery::Read,
            )
        },
        player(
            3,
            "09:14",
            "Lighthouse Loop. I went straight back to the lobby.",
        ),
    ]
}

/// Static examples of the support desk and case review, with fictional records.
#[component]
pub fn CommsGallery() -> Element {
    rsx! {
        Card {
            title: "Missing race medal",
            tag: rsx! { Tag { label: "Ticket 217", tone: TagTone::Blue } },
            action: rsx! { Presence { state: PresenceState::InGame("Harbor".into()) } },
            div { class: "gallery-pair",
                ChatThread {
                    id: "comms-race", label: "Race medal conversation", messages: transcript(),
                    first_unread: 3, on_load_older: |_| {}, on_action: |_| {}, can_moderate: true,
                }
                div { class: "ui-stack",
                    TypingIndicator { author: "Tide Runner" }
                    Composer {
                        id: "comms-race-reply", value: "I found your finish time.\nI’ll check the reward log next.",
                        on_edit: |_| {}, on_send: |_| {}, limit: 500,
                        quick_replies: vec![
                            QuickReply { label: "Ask for time".into(), text: "When did you finish?".into() },
                            QuickReply { label: "Check results".into(), text: "I’ll check the results.".into() },
                        ],
                        attachments: rsx! {
                            Button { label: "Attach a file", icon: Glyph::Plus, icon_only: true, size: ControlSize::Small }
                            Button { label: "Remove results.txt", variant: ButtonVariant::Ghost, icon: Glyph::Close,
                                size: ControlSize::Small }
                        }
                    }
                    h4 { "Presence" }
                    div { class: "ui-row",
                        for state in [PresenceState::Online, PresenceState::Away, PresenceState::Busy, PresenceState::Offline] {
                            Presence { state }
                        }
                        Presence { state: PresenceState::InGame("Lighthouse Loop".into()) }
                    }
                }
            }
        }
        h3 { "Message actions and delivery" }
        div { class: "gallery-pair",
            for (id, class, delivery, body) in [
                ("Hover", "ui-preview-hover", Delivery::Queued, "You can pick up the medal when you reconnect."),
                ("Focus", "ui-preview-focus", Delivery::Sending, "The next race starts in five minutes."),
                ("Pressed", "ui-preview-press", Delivery::Failed, "Can you see your medal now?"),
                ("Actions", "ui-force-focus", Delivery::Delivered, "The medal is in your locker."),
            ] {
                div { class: "ui-stack {class}",
                    span { class: "ui-caption", "{id}" }
                    Message { id: "comms-message-{id}",
                        message: ChatMessage { avatar: Some(rsx! { IslandMark {} }), ..sample(4, "09:21", body, delivery) },
                        on_action: |_| {}, can_moderate: true, initial_open: id == "Actions",
                    }
                }
            }
        }
        h3 { "Replies" }
        div { class: "gallery-pair",
            for (key, class, draft) in [
                ("Empty", "", ""),
                ("Hover", "ui-preview-hover", "Which lobby?"),
                ("Focus", "ui-preview-focus", "Is your locker open?"),
                ("Pressed", "ui-preview-press", "Thanks for checking."),
                ("Pending", "", "Here is your result."),
                ("Muted", "", "Please check again."),
                ("Error", "", "This draft is still here."),
                ("Limit", "", "This message is too long to send."),
            ] {
                div { class: "ui-stack {class}",
                    span { class: "ui-caption", "{key}" }
                    Composer {
                        id: "comms-draft-{key}", value: draft, on_edit: |_| {}, on_send: |_| {}, limit: 30,
                        pending: key == "Pending",
                        muted: (key == "Muted").then(|| SenderMute {
                            reason: "Repeated messages in chat.".into(), until: "10:15 UTC".into(),
                        }),
                        error: (key == "Error").then(|| "Could not send. Reconnect and try again.".to_owned()),
                    }
                }
            }
        }
        h3 { "Conversation history" }
        div { class: "gallery-pair",
            ChatThread { id: "comms-paused", label: "Paused conversation", messages: transcript(),
                initially_paused: true, first_unread: 3, on_load_older: |_| {}, loading: true }
            div { class: "ui-stack",
                ChatThread { id: "comms-empty", label: "New conversation", messages: vec![] }
                ChatThread { id: "comms-loading", label: "Opening conversation", messages: vec![], loading: true }
                ChatThread { id: "comms-failed", label: "Unavailable conversation", messages: vec![],
                    on_load_older: |_| {}, error: "Reconnect and retry to load older messages." }
            }
        }
        DeskGallery {}
        ModerationGallery {}
        NotificationsGallery {}
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn gallery_renders_all_four_workflows_and_preview_states() {
    let html = super::render(CommsGallery);
    for marker in [
        "ui-thread-log",
        "ui-composer",
        "ui-typing-dots",
        "ui-presence",
        "ui-ticket-inbox",
        "ui-ticket-card",
        "ui-canned-replies",
        "ui-report-excerpt",
        "ui-moderation",
        "Confirm ban",
        "Revoked",
        "ui-timeline",
        "ui-notification-center",
        "ui-preview-hover",
        "ui-preview-focus",
        "ui-preview-press",
    ] {
        assert!(html.contains(marker), "missing {marker}");
    }
}
