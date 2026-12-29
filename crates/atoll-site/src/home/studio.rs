//! A local, deliberately scripted example followed by genuine Studio views.

use atoll_ui::ASSISTANT_NAME;
use dioxus::prelude::*;

use crate::assets::SHOTS;

pub(super) fn tour(single: bool) -> Element {
    let captions = [
        "See who needs help and review player reports.",
        "Pick a game and make its rules your own.",
        "Compare maps, cut through terrain and leave comments.",
    ];
    rsx! {
        div { class: "passage talk",
            div { class: "words port",
                h2 { id: "tern-heading",
                    span { "Ask {ASSISTANT_NAME}," } " " span { "or do it yourself" }
                }
                div { class: "chat panel", role: "group", aria_label: "Example conversation",
                    p { class: "ask", strong { "You" } "Can you make a compass called North Star?" }
                    p { strong { "{ASSISTANT_NAME}" }
                        "I’ll start an item draft with that name. Only your team will see it. Ready?"
                    }
                    details {
                        summary { class: "key action", "data-say": "tern:talk=4", "Yes" }
                        p { strong { "{ASSISTANT_NAME}" } "Draft started. You can check the compass before you publish it." }
                    }
                }
                p { class: "ribbon note",
                    "This is an example. Tern is off by default and needs your own AI provider. It can’t approve changes or ban players. We’ve only tested it with prepared answers. Your own AI tools can connect through MCP."
                }
            }
        }
        div { class: "gallery", id: "studio",
            h3 { "Everything in one place" }
            for ((file, alt, width, height), caption) in SHOTS.into_iter().zip(captions) {
                figure {
                    figcaption { class: "ribbon", "{caption}" }
                    if single {
                        {screenshot(file, alt, width, height)}
                    } else {
                        a { href: file, {screenshot(file, alt, width, height)} }
                    }
                }
            }
        }
    }
}

fn screenshot(file: &str, alt: &str, width: u32, height: u32) -> Element {
    rsx! {
        img { src: file, alt, width: "{width}", height: "{height}", loading: "lazy", decoding: "async" }
    }
}
