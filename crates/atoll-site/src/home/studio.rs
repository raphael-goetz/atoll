//! Small, local Studio examples. No control here connects to a server.

use atoll_ui::{ASSISTANT_NAME, Avatar, AvatarSize, Glyph, Icon, Status, StatusPill};
use dioxus::prelude::*;

use super::{figure, view};
use crate::assets::SHOTS;

pub(super) fn tour(single: bool) -> Element {
    let (file, alt, width, height) = SHOTS[0];
    let shot = rsx! {
        img { src: file, alt, width: "{width}", height: "{height}", loading: "lazy", decoding: "async" }
    };
    rsx! {
        section { class: "band stop", id: "studio",
            div { class: "wide stack",
                div { class: "banner",
                    {figure("helper")}
                    h2 { "Run it all " span { "from Studio" } }
                }
                p { class: "centre", "Look up a player, review a report or try a reply. This sample network runs only on this page." }
                div { class: "desk",
                    {servers()}
                    {players()}
                    {report()}
                    {support()}
                    div { class: "panel backups",
                        h3 { Icon { glyph: Glyph::Clock, size: 20 } "Backups" }
                        label { class: "switch",
                            input { r#type: "checkbox", role: "switch", checked: true }
                            span { "Daily at 04:00" }
                        }
                        p { class: "scheduled", "Next backup tomorrow" }
                        p { class: "stopped", "Schedule paused" }
                        details {
                            summary { class: "key", span { "Back up now" } span { "Dismiss result" } }
                            p { "Backup complete. Saved just now." }
                        }
                    }
                }
                figure { class: "studio-shot",
                    figcaption { "Studio Home with test players" }
                    if single { {shot} } else {
                        a { href: file, aria_label: "Open the Studio Home screenshot at full size", {shot} }
                    }
                }
            }
        }
    }
}

fn servers() -> Element {
    rsx! {
        div { class: "panel servers",
            h3 { Icon { glyph: Glyph::Servers, size: 20 } "Servers" }
            for (name, count) in [("Lobby", 3), ("Capture", 8), ("Survival", 2)] {
                {server(name, count)}
            }
            details {
                summary { class: "key", span { "Start another game" } span { "Stop Ring" } }
                {server("Ring", 0)}
            }
        }
    }
}

fn server(name: &str, count: u8) -> Element {
    rsx! {
        div { class: "entry",
            strong { "{name}" }
            StatusPill { status: Status::Healthy, label: "Online" }
            span { "{count} players" }
        }
    }
}

fn players() -> Element {
    rsx! {
        div { class: "panel players",
            h3 { Icon { glyph: Glyph::Players, size: 20 } "Players" }
            label { class: "tool search",
                Icon { glyph: Glyph::Search, size: 20 }
                input { r#type: "search", placeholder: "Find a player", aria_label: "Find a player", "data-search": "" }
            }
            for (name, place) in [("Nova", "Lobby"), ("Felix", "Capture"), ("Kelp", "Survival")] {
                div { class: "entry", "data-player": name,
                    Avatar { name, size: AvatarSize::Small, decorative: true }
                    strong { "{name}" }
                    span { "{place}" }
                }
            }
            p { class: "no-match", "No matching player." }
        }
    }
}

fn report() -> Element {
    rsx! {
        div { class: "panel report",
            h3 { Icon { glyph: Glyph::Shield, size: 20 } "Report" }
            p { strong { "Felix" } " was reported for advertising in chat." }
            blockquote { "“Meet me at the market in the lobby!”" }
            details {
                summary { class: "key", span { "Close report" } span { "Reopen example" } }
                p { "Closed. Nothing wrong." }
            }
        }
    }
}

fn support() -> Element {
    rsx! {
        div { class: "panel help",
            h3 { Icon { glyph: Glyph::Chat, size: 20 } "Inbox" }
            p { strong { "Nova" } " Where do I find my friends?" }
            blockquote { "Meet at the market in the lobby." }
            details {
                summary { class: "key action", span { "Send reply" } span { "Reset example" } }
                p { "Delivered to Nova." }
            }
        }
    }
}

pub(super) fn conversation() -> Element {
    rsx! {
        section { class: "wide pair stop", id: "tern",
            div { class: "stack",
                h2 { "Ask {ASSISTANT_NAME}, " span { "or do it yourself" } }
                {view("tern", "half", "0.5")}
            }
            div { class: "stack",
                div { class: "chat panel", role: "group", aria_label: "Example conversation",
                    {figure("tern-perch")}
                    p { class: "ask", strong { "You" } "Can you make a compass called North Star?" }
                    p { strong { "{ASSISTANT_NAME}" } "I can start an item draft. Shall I go ahead?" }
                    div { class: "plan",
                        Icon { glyph: Glyph::Box, size: 24 }
                        div { strong { "North Star" } "Compass · Draft for your team" }
                    }
                    details {
                        summary { class: "key action", "data-say": "tern:talk=4", span { "Start draft" } span { "Reset example" } }
                        p { strong { "{ASSISTANT_NAME}" } "Draft started. Check the compass before you publish it." }
                    }
                }
                p { class: "note",
                    "This is an example. Tern is off by default and needs your own AI provider. It can’t approve changes or ban players. We’ve only tested it with prepared answers."
                }
            }
        }
    }
}
