//! Separate the one-machine load test from the smaller, proxied comparison.

use atoll_ui::{Glyph, Icon, Section, SectionHeader, SectionStat, StatsBand, TagTone};
use dioxus::prelude::*;

use super::{CodeLink, PUMPKIN, figure, terminal_header, view};
use crate::facts::*;

pub(super) fn measurements(single: bool) -> Element {
    let [few, more, most] = SMALL_STEPS;
    let stats = [
        ("Bots", PLAYERS.to_string()),
        ("CPU threads", CPU_THREADS.to_string()),
        ("GiB of memory", memory_gib()),
    ]
    .into_iter()
    .map(|(label, value)| SectionStat {
        label: label.to_owned(),
        value,
    })
    .collect::<Vec<_>>();
    rsx! {
        Section { id: "deep", band: true, reveal: false,
            SectionHeader { eyebrow: "Numbers", tone: TagTone::Blue, id: "load", title: "{PLAYERS} bots on one computer",
                lead: "One desktop computer ran a lobby, {ARENAS} and a survival server for {LOAD_TIME}."
            }
            StatsBand { label: "Desktop load", stats }
            div { class: "pair",
                {view("deep", "half", "scroll")}
                figure { class: "comparison stack",
                    h3 { "How many bots {SMALL_THREADS} CPU threads carry" }
                    figcaption { "The most bots that a proxy, a lobby and an arena ran at full speed. Higher is better." }
                    dl {
                        for (name, bots, series) in [("Atoll", ATOLL_BOTS, "atoll"), ("Paper with Velocity", PAPER_BOTS, "paper")] {
                            div {
                                dt { "{name}" }
                                dd { "{bots} bots" }
                                dd { class: "meter {series}", aria_hidden: "true", span {} }
                            }
                        }
                    }
                    p { class: "note",
                        "We tried {few}, {more} and {most} bots in flat worlds on a desktop computer, {SMALL_DATE}. Paper with Velocity was too slow with {more}. With {few} bots, Atoll used {SMALL_ATOLL_GIB} GiB of memory. Paper with Velocity used {SMALL_PAPER_GIB} GiB, the least we gave it."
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
        Section { id: "chart", reveal: false,
            SectionHeader { eyebrow: "Status", title: "Where it stands",
                lead: "Atoll is in pre-alpha. Host it on Linux or macOS and join with Java Edition {JAVA}."
            }
            p { class: "live note", "Choose a feature to find it on the chart." }
            div { class: "legend", id: "status",
                div { class: "today ui-bento-card",
                    h3 { "Works today" }
                    ul {
                        {entry(1, "Meet in the lobby")}
                        {entry(2, "Play as a party")}
                        {entry(3, "Make items")}
                        {entry(4, "Manage it in Studio")}
                        {entry(5, "Make a game without code")}
                        {entry(6, "Review reports")}
                        {entry(9, "Ban appeals on the web")}
                    }
                }
                div { class: "later ui-bento-card",
                    h3 { "Coming next" }
                    ul {
                        {entry(8, "Ready-made downloads")}
                        {entry(7, "The Nether and the End")}
                    }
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

pub(super) fn dawn(repo: &str, single: bool) -> Element {
    // The default clone command must match the README verbatim. Quote a
    // configured URL for the shell and keep its destination independent of its name.
    let source = if repo == crate::page::REPOSITORY {
        repo.to_owned()
    } else {
        let quoted = repo.replace('\'', "'\\''");
        format!("'{quoted}' atoll")
    };
    rsx! {
        Section { id: "build", reveal: false,
            div { class: "source stack",
                    SectionHeader { eyebrow: "Source", tone: TagTone::Green, centered: true, title: "Build and start Atoll",
                        lead: "With Git and Rust on Linux or macOS, run these commands in a terminal. The first build takes a while."
                    }
                    {command("fetch-source", &source)}
                    p {
                        "Choose a Studio password of at least 12 characters. Keep the terminal open. Sign in as "
                        code { "owner" } " at " code { "http://127.0.0.1:8080/" } ". In Java Edition {JAVA}, join "
                        code { "127.0.0.1:25565" } "."
                    }
            }
        }
        crate::docs::Landing { repo: repo.to_owned(), single }
        Section { id: "questions", reveal: false,
            {questions()}
            p { class: "thanks",
                "Atoll builds on " a { href: PUMPKIN, "Pumpkin" }
                ", a Minecraft server written in Rust. Thank you to everyone who makes it."
            }
        }
        section { class: "ui-media-band", id: "dawn",
            div { class: "farewell",
                h2 { "It’s yours" }
                p { "Atoll is free software under the GPL. Run it, change it, share it. There’s no paid version." }
                CodeLink { repo: repo.to_owned() }
            }
            {view("dawn", "hero", "scroll")}
            {figure("cat")}
        }
    }
}

fn command(id: &str, source: &str) -> Element {
    rsx! {
        div { class: "command terminal ui-bento-card",
            {figure("chest")}
            {terminal_header(Some(id))}
            pre {
                code { id,
                    span { class: "clone", "git clone " span { "{source}" } }
                    "\ncd atoll\ncargo xtask studio\ncargo xtask games\ncargo run --locked -p atoll -- up"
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
            "Can I use Paper plugins?",
            "No. Items, menus, parties, moderation and backups are built in, and you can write your own rules in Rust.",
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
        div { class: "pair",
            h2 { "Questions" }
            div {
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
}
