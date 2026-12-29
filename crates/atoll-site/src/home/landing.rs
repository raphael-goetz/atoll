//! Separate the one-machine load test from the smaller, proxied comparison.

use atoll_ui::{Glyph, Icon};
use dioxus::prelude::*;

use super::{CodeLink, PUMPKIN, figure, view};
use crate::facts::*;

pub(super) fn measurements(single: bool) -> Element {
    let memory = memory_gib();
    rsx! {
        section { id: "deep", class: "wide stop stack",
            h2 { id: "load", "{PLAYERS} bots " span { "on one computer" } }
            p { "One desktop computer ran a lobby, {ARENAS} and a survival server for {LOAD_TIME}." }
            dl { class: "stats",
                div { class: "panel", dt { "Bots" } dd { "{PLAYERS}" } }
                div { class: "panel", dt { "CPU threads" } dd { "{CPU_THREADS}" } }
                div { class: "panel", dt { "GiB of memory" } dd { "{memory}" } }
            }
            div { class: "pair",
                {view("deep", "half", "scroll")}
                figure { class: "comparison stack",
                    h3 { "A separate test with {COMPARISON_BOTS} bots" }
                    figcaption { "CPU time per bot per second, including each proxy. Lower is better." }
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
                        "One round with bots in flat worlds on a desktop computer, {COMPARISON_DATE}. With {FEWER_BOTS} bots, Atoll used {FEWER_ATOLL_MS} ms and Paper with Velocity used {FEWER_PAPER_MS} ms."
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
        section { class: "wide stop stack", id: "chart",
            h2 { "Where it stands" }
            p { "Atoll is in pre-alpha. No community has run it yet. Host on Linux or macOS and join with Java Edition {JAVA} only." }
            p { class: "live note", "Choose a feature to find it on the chart." }
            div { class: "legend", id: "status",
                div { class: "today panel",
                    h3 { "Works today" }
                    ul {
                        {entry(1, "Meet in the lobby")}
                        {entry(2, "Play as a party")}
                        {entry(3, "Make items")}
                        {entry(4, "Run Studio")}
                        {entry(5, "Build together")}
                        {entry(6, "Review reports")}
                    }
                }
                div { class: "later panel",
                    h3 { "Not yet" }
                    ul {
                        {entry(7, "Travel to the Nether or the End")}
                        {entry(8, "Run Java plugins")}
                        {entry(9, "Used by a real community")}
                        li { "Appeal a ban" }
                    }
                    p { class: "note", "There’s no ready download yet. For now, build from source." }
                }
                {view("chart", "small", "0.5")}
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
    // The default clone command must match the README verbatim. Quote a
    // configured URL for the shell and keep its destination independent of its name.
    let clone = if repo == crate::page::REPOSITORY {
        format!("git clone {repo}")
    } else {
        let quoted = repo.replace('\'', "'\\''");
        format!("git clone '{quoted}' atoll")
    };
    let build = format!(
        "{clone}\ncd atoll\ncargo xtask studio\ncargo xtask games\ncargo run --locked -p atoll -- up"
    );
    rsx! {
        section { class: "wide stop", id: "build",
            div { class: "ground panel",
                {terrain()}
                {figure("chest")}
                div { class: "stack",
                    h2 { "Build and start Atoll" }
                    p { "With Git and Rust on Linux or macOS, run these commands in a terminal. The first build takes a while." }
                    {command("fetch-source", &build)}
                    p {
                        "Choose a Studio password of at least 12 characters. Keep the terminal open. Sign in as "
                        code { "owner" } " at " code { "http://127.0.0.1:8080/" } ". In Java Edition {JAVA}, join "
                        code { "127.0.0.1:25565" } "."
                    }
                }
            }
            {questions()}
            p { class: "thanks",
                "Atoll builds on " a { href: PUMPKIN, "Pumpkin" }
                ", a Minecraft server written in Rust. Thank you to everyone who makes it."
            }
        }
        section { class: "wide stop stack", id: "dawn",
            div { class: "farewell",
                h2 { "It’s yours" }
                p { "Atoll is free software under the GPL. Run it, change it, share it. There’s no paid version." }
                CodeLink { repo: repo.to_owned() }
            }
            {view("dawn", "hero", "play")}
            {figure("cat")}
        }
    }
}

fn command(id: &str, text: &str) -> Element {
    rsx! {
        div { class: "command",
            pre { code { id, "{text}" } }
            button { class: "tool key", "data-copy": id, aria_describedby: id,
                Icon { glyph: Glyph::Copy, size: 20 } "Copy"
            }
            span { "data-copy-status": "", role: "status", aria_atomic: "true" }
        }
    }
}

/// A repeating soil tile, with a separate strip of turf along the top edge.
fn terrain() -> Element {
    rsx! {
        svg { class: "terrain", width: "100%", height: "64", "aria-hidden": "true", "shape-rendering": "crispEdges",
            defs {
                pattern { id: "soil", width: "32", height: "32", view_box: "0 0 64 64", "patternUnits": "userSpaceOnUse",
                    rect { width: "64", height: "64", fill: "#8A5138" }
                    path { fill: "#5C3326", d: "M0 56h56V0h8v64H0zM4 20h8v4h8v8H4zM32 8h12v8H32zM32 36h16v8H36v4h-4zM8 44h8v8H8z" }
                    path { fill: "#B9774F", d: "M0 0h48v4H4v12H0zM20 8h8v8h-8zM36 24h12v8h-8v-4h-4zM8 36h16v4H8zM24 48h4v4h-4z" }
                }
                pattern { id: "turf", width: "32", height: "32", view_box: "0 0 64 48", preserve_aspect_ratio: "none", "patternUnits": "userSpaceOnUse",
                    path { fill: "#296134", d: "M0 0h64v32H52v12H40V28H20v8H8v-8H0z" }
                    path { fill: "#5D9C33", d: "M0 0h60v24H48v12h-4V20H16v8h-4v-8H0z" }
                    path { fill: "#ADCE24", d: "M0 0h64v8H44v4H28v8h-4V8H8v4H0zM52 12h4v8h-4z" }
                    path { fill: "#FAD65C", d: "M0 0h28v4H0zM40 0h16v4H40z" }
                }
            }
            rect { width: "100%", height: "100%", fill: "url(#soil)" }
            rect { width: "100%", height: "32", fill: "url(#turf)" }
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
            "Are backups automatic?",
            "First choose Set up backups in Studio and save the recovery key somewhere safe. Then start the schedule.",
        ),
        (
            "What can Tern do?",
            "Tern can draft an item, mob or menu for your team to review. Only people can approve changes.",
        ),
    ];
    rsx! {
        div { id: "questions", class: "panel",
            h3 { "Questions" }
            details {
                summary { "How do friends join?" Icon { glyph: Glyph::ChevronDown, size: 20 } }
                p {
                    "In Studio, choose who can join under Settings → Joining. Stop Atoll with Ctrl-C. Restart with "
                    code { "cargo run --locked -p atoll -- up --friends" }
                    ". Share the home network address it prints. Friends outside your home also need you to set up your router."
                }
            }
            for (question, answer) in questions {
                details {
                    summary { "{question}" Icon { glyph: Glyph::ChevronDown, size: 20 } }
                    p { "{answer}" }
                }
            }
        }
    }
}
