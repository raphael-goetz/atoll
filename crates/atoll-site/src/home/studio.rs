//! Small, local Studio examples. No control here connects to a server.

use atoll_ui::{
    ASSISTANT_NAME, Avatar, AvatarSize, BentoCard, BentoGrid, ControlSize, Glyph, Icon, MediaFrame,
    SearchField, Section, SectionHeader, Status, StatusPill, Switch, TagTone,
};
use dioxus::prelude::*;

use super::{figure, view};
use crate::assets::SHOTS;

#[component]
pub(super) fn StudioTour(single: bool) -> Element {
    let (file, alt, width, height) = SHOTS[0];
    let shot = rsx! {
        img { src: file, alt, width: "{width}", height: "{height}", loading: "lazy", decoding: "async" }
    };
    rsx! {
        Section { id: "studio", band: true, reveal: false,
            SectionHeader { eyebrow: "Studio", tone: TagTone::Blue, centered: true, title: "Run it all from Studio",
                lead: "Look up a player, review a report or try a reply. This sample network runs only on this page."
            }
            div { class: "desk",
                {figure("helper")}
                BentoGrid {
                    {servers()}
                    {players()}
                    {report()}
                    {support()}
                    BentoCard { title: "Backups", copy: "",
                        div { class: "backups",
                        Switch { id: "daily", label: "Daily at 04:00", checked: true, on_toggle: |_| {} }
                        p { class: "scheduled", "Next backup tomorrow" }
                        p { class: "stopped", "Schedule paused" }
                        details { "data-demo": "",
                            summary { class: "ui-btn", "data-variant": "secondary", span { "Back up now" } span { "Dismiss result" } }
                            p { "Backup complete. Saved just now." }
                        }
                        }
                    }
                }
            }
            figure { class: "studio-shot",
                    figcaption { "Studio Home with test players" }
                    MediaFrame { ratio: (1440, 476),
                        if single { {shot.clone()} } else {
                            a { href: file, "data-opens": "studio-picture", aria_label: "Open the Studio Home screenshot at full size",
                                {shot.clone()}
                            }
                        }
                    }
            }
            if !single {
                dialog { class: "shot", id: "studio-picture", aria_labelledby: "studio-picture-title",
                    div {
                        h3 { id: "studio-picture-title", "Studio Home with test players" }
                        button { class: "ui-btn", "data-variant": "secondary", "data-size": "lg", r#type: "button",
                            Icon { glyph: Glyph::Close, size: 20 } "Close"
                        }
                    }
                    div { role: "region", aria_labelledby: "studio-picture-title", tabindex: "0", {shot} }
                }
            }
        }
    }
}

fn servers() -> Element {
    rsx! {
        BentoCard { title: "Servers", copy: "", wide: true,
            div { class: "servers",
            for (name, count) in [("Lobby", 3), ("Capture", 8), ("Survival", 2)] {
                {server(name, count)}
            }
            details { "data-demo": "",
                summary { class: "ui-btn", "data-variant": "secondary", span { "Start another game" } span { "Stop Ring" } }
                {server("Ring", 0)}
            }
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
        BentoCard { title: "Players", copy: "",
            div { class: "players",
            div { class: "tool search",
                SearchField {
                    id: "player-search", label: "Find a player", placeholder: "Find a player",
                    value: "", size: ControlSize::Large, on_edit: |_| {},
                }
            }
            for (name, place) in [("Nova", "Lobby"), ("Felix", "Capture"), ("Kelp", "Survival")] {
                div { class: "entry", "data-player": name,
                    Avatar { name, size: AvatarSize::Small, decorative: true }
                    strong { "{name}" }
                    span { "{place}" }
                }
            }
            p { class: "tool note", role: "status", aria_atomic: "true", "data-search-status": "", "3 players found." }
            }
        }
    }
}

fn report() -> Element {
    rsx! {
        BentoCard { title: "Report", copy: "",
            div { class: "report",
            p { strong { "Felix" } " was reported for advertising in chat." }
            blockquote { "“Meet me at the market in the lobby!”" }
            details { "data-demo": "",
                summary { class: "ui-btn", "data-variant": "secondary", span { "Close report" } span { "Reopen example" } }
                p { "Closed. Nothing wrong." }
            }
            }
        }
    }
}

fn support() -> Element {
    rsx! {
        BentoCard { title: "Inbox", copy: "",
            div { class: "help",
            p { strong { "Nova" } " Where do I find my friends?" }
            blockquote { "Meet at the market in the lobby." }
            details { "data-demo": "",
                summary { class: "ui-btn", "data-variant": "primary", span { "Send reply" } span { "Reset example" } }
                p { "Delivered to Nova." }
            }
            }
        }
    }
}

pub(super) fn conversation(single: bool) -> Element {
    rsx! {
        Section { id: "tern", reveal: false,
            div { class: "pair",
                div { class: "story",
                SectionHeader { eyebrow: "Tern", tone: TagTone::Amber, title: "Ask {ASSISTANT_NAME}, or do it yourself" }
                div { class: "chat ui-bento-card", role: "group", aria_label: "Example conversation",
                    p { class: "ask", strong { "You" } "Can you make a compass called North Star?" }
                    p { strong { "{ASSISTANT_NAME}" } "I can start an item draft. Shall I go ahead?" }
                    div { class: "plan",
                        Icon { glyph: Glyph::Box, size: 24 }
                        div { strong { "North Star" } "Compass · Draft for your team" }
                    }
                    details { "data-demo": "",
                        summary { class: "ui-btn", "data-variant": "primary", "data-say": "tern:talk=4", span { "Start draft" } span { "Reset example" } }
                        p { strong { "{ASSISTANT_NAME}" } "Draft started. Check the compass before you publish it." }
                    }
                }
                p { class: "note",
                    "This is an example. Tern is off by default and needs your own AI provider. It can’t approve changes or ban players. We’ve only tested it with prepared answers. "
                    if single {
                        "You can connect your own AI tools through MCP."
                    } else {
                        a { href: "docs/tern.html#use-your-own-ai-client", "Connect your own AI tools through MCP" }
                    }
                }
                }
                {view("tern", "half", "0.5")}
            }
        }
    }
}
