//! Separate the one-machine load test from the smaller, proxied comparison.

use atoll_ui::{Glyph, Icon};
use dioxus::prelude::*;

use super::{CodeLink, PUMPKIN};
use crate::facts::*;

pub(super) fn measurements(single: bool) -> Element {
    let memory = memory_gib();
    rsx! {
        div { class: "passage load", id: "load",
            div { class: "words port",
                h2 { id: "deep-heading",
                    span { class: "count", "{PLAYERS} bots" } " " span { "on one computer" }
                }
                div { class: "panel depth",
                    dl {
                        div { dt { "CPU threads" } dd { "{CPU_THREADS}" } }
                        div { dt { "GiB of memory" } dd { "{memory}" } }
                    }
                    p {
                        "One desktop computer ran a lobby, {ARENAS} and a survival server for {LOAD_TIME}."
                    }
                }
            }
        }
        div { class: "passage comparison",
            div { class: "words port",
                h3 { span { "The same {COMPARISON_BOTS} bots," } " " span { "two networks" } }
                figure { class: "panel depth",
                    figcaption { "CPU time per bot per second, including the proxy. Less is better." }
                    dl {
                        for (name, time, series) in [("Atoll", ATOLL_MS, "atoll"), ("Paper with Velocity", PAPER_MS, "paper")] {
                            div {
                                dt { "{name}" }
                                dd { "{time} ms" }
                                dd { class: "meter {series}", aria_hidden: "true", span {} }
                            }
                        }
                    }
                    p { class: "note",
                        "One round with bots in flat worlds on a desktop computer, {COMPARISON_DATE}. With {FEWER_BOTS} bots the gap was smaller."
                    }
                    if !single {
                        a { href: "numbers.html", "How we measured" Icon { glyph: Glyph::ArrowRight } }
                    }
                }
            }
        }
    }
}

pub(super) fn chart() -> Element {
    rsx! {
        div { class: "words port",
            h2 { id: "chart-heading", span { "Where it stands" } }
            div { class: "panel legend", id: "status",
                p { "Atoll is in pre-alpha. No community has run it yet." }
                div { class: "keys", role: "radiogroup", aria_label: "Show on the chart",
                    label {
                        input { r#type: "radio", name: "key", value: "today", checked: true }
                        "Works today"
                    }
                    label {
                        input { r#type: "radio", name: "key", value: "later" }
                        "Not yet"
                    }
                }
                div { class: "today",
                    h3 { "Works today" }
                    p { "Host on Linux or macOS. Join with Java Edition {JAVA} only." }
                    ul {
                        {entry(1, "Meet in the lobby")}
                        {entry(2, "Play as a party")}
                        {entry(3, "Make items")}
                        {entry(4, "Run Studio")}
                        {entry(5, "Build together")}
                        {entry(6, "Review reports")}
                    }
                }
                div { class: "later",
                    h3 { "Not yet" }
                    ul {
                        {entry(7, "Travel to the Nether or the End")}
                        {entry(8, "Run Java plugins")}
                        {entry(9, "Run a proven community network")}
                        li { "Appeal a ban" }
                    }
                    p { "There’s no ready download yet. For now, build from source." }
                }
            }
        }
    }
}

fn entry(look: u8, name: &str) -> Element {
    rsx! {
        li {
            span { class: "static", "{name}" }
            button { class: "live", "data-look": "{look}", "data-say": "chart:look={look}", "{name}" }
        }
    }
}

pub(super) fn dawn(repo: &str) -> Element {
    // Configured HTTPS URLs may contain shell metacharacters. A quoted
    // argument and an explicit destination keep the commands independent of
    // both the project name and the user's shell expansions.
    let quoted = repo.replace('\'', "'\\''");
    rsx! {
        div { class: "words overhead",
            h2 { id: "dawn-heading", span { "It’s yours" } }
            p { class: "ribbon",
                "Atoll is free software under the GPL. Run it, change it, share it. There’s no paid version."
            }
            div { class: "actions",
                CodeLink { repo: repo.to_string() }
                a { class: "key", href: "#build", "Build it" Icon { glyph: Glyph::ArrowDown, size: 20 } }
            }
        }
        div { class: "ashore",
            div { class: "wrap",
                div { id: "build",
                    h3 { "Build and start Atoll" }
                    p { "With Git and Rust on Linux or macOS, build an archive for your computer." }
                    pre { code { "git clone '{quoted}' atoll\ncd atoll\ncargo xtask dist" } }
                    p {
                        "Check the archive in " code { "target/dist" } " against its "
                        code { ".sha256" } " file. Unpack it and run this in the new folder."
                    }
                    pre { code { "./atoll up" } }
                    p { "Choose your Studio password, then join " code { "127.0.0.1:25565" } " in Java Edition {JAVA}." }
                }
                {questions()}
                p { class: "thanks",
                    "Atoll builds on " a { href: PUMPKIN, "Pumpkin" }
                    ", a Minecraft server written in Rust. Thank you to everyone who makes it."
                }
            }
        }
    }
}

fn questions() -> Element {
    let questions = [
        (
            "What does it cost?",
            "Atoll costs nothing. You pay for the computer, traffic and electricity. An optional AI provider may charge you.",
        ),
        (
            "Do I need to write code?",
            "You can make a game from a template in Studio. To write entirely new rules, use Rust.",
        ),
        (
            "How do friends join?",
            "Restart with ./atoll up --friends to let people on your home network join. For friends elsewhere, you’ll also need to set up your router.",
        ),
        (
            "Are backups automatic?",
            "First choose Set up backups in Studio and save the recovery key somewhere safe. Then start the schedule.",
        ),
        (
            "What can Tern do?",
            "Tern can draft an item, mob or menu for your team to review. Only people can approve changes.",
        ),
    ];
    rsx! {
        div { id: "questions",
            h3 { "Questions" }
            for (question, answer) in questions {
                details {
                    summary { "{question}" Icon { glyph: Glyph::ChevronDown, size: 20 } }
                    p { "{answer}" }
                }
            }
        }
    }
}
