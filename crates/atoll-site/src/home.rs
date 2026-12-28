//! The landing page works as local files, a single handout or a published site.

use atoll_ui::{ASSISTANT_NAME, Button, ButtonVariant, ControlSize, Glyph, Icon};
use dioxus::prelude::*;

use crate::{
    art::Picture,
    assets::SHOTS,
    config::Publish,
    facts::*,
    page::{Brand, Headline, INTRO, Sea},
};

pub(crate) const PUMPKIN: &str = "https://github.com/Pumpkin-MC/Pumpkin";
const STATUS_LINK: &str = "See what works today";

pub(crate) fn home(publish: Option<&Publish>, single: bool) -> Element {
    let join = publish.and_then(|config| config.join.as_ref());
    let (label, destination) = match join {
        Some(invite) => (invite.label.clone(), invite.link.clone()),
        None => (STATUS_LINK.to_owned(), "#status".to_owned()),
    };
    let show_status_link = join.is_some();
    let repository = publish.and_then(|config| config.repository.clone());
    let has_repository = repository.is_some();
    rsx! {
        a { class: "ui-skip", href: "#main", "Skip to content" }
        header { class: "mast wide",
            Brand {}
            nav { aria_label: "On this page",
                a { href: "#studio", "Studio" }
                a { href: "#make", "Games" }
                a { href: "#ghost-house", "Ghost House" }
                a { href: "#numbers", "Numbers" }
            }
            a { class: "stage", href: "#status", "Pre-alpha" }
        }
        main { id: "main", tabindex: "-1",
            section { class: "wide hero",
                div { class: "opening",
                    Headline {}
                    p { "{INTRO}" }
                    Actions { label, destination, show_status_link, repository }
                }
                Sea {}
            }
            Studio { single }
            Make {}
            GhostHouse {}
            Machine { single }
            Status { has_repository }
        }
    }
}

// Button creates an event handler even for a native link. Build it inside
// the SSR component runtime, after the outer document has been assembled.
#[component]
fn Actions(
    label: String,
    destination: String,
    show_status_link: bool,
    repository: Option<String>,
) -> Element {
    rsx! {
        div { class: "actions",
            Button { label, href: destination, size: ControlSize::Large, variant: ButtonVariant::Game }
            if show_status_link {
                a { href: "#status", "{STATUS_LINK}" Icon { glyph: Glyph::ArrowDown, size: 18 } }
            }
            if let Some(url) = repository {
                a { href: url, "Get the code" Icon { glyph: Glyph::ArrowRight, size: 18 } }
            }
        }
    }
}

#[component]
fn Studio(single: bool) -> Element {
    rsx! {
        section { id: "studio", class: "band",
            div { class: "wrap studio",
                h2 { "Run it all from one web app" }
                p { "See what needs your attention, make a game and fly through your maps in 3D." }
                figure {
                    div { class: if single { "shots full" } else { "shots" },
                        for (index, (file, alt)) in SHOTS.into_iter().enumerate() {
                            if single {
                                {screenshot(file, alt, index)}
                            } else {
                                a { key: "{file}", href: file, {screenshot(file, alt, index)} }
                            }
                        }
                    }
                    figcaption { class: "note", "Studio with a test network" }
                }
            }
        }
    }
}

fn screenshot(file: &'static str, alt: &'static str, index: usize) -> Element {
    rsx! {
        img { src: file, alt, width: "1440", height: "900", loading: if index == 0 { "eager" } else { "lazy" } }
    }
}

#[component]
fn Make() -> Element {
    let steps = [
        (
            Picture::Arena,
            "Make a game",
            "Start from a template and set your own rules. Test bots have to finish a round before you can open the game to players.",
        ),
        (
            Picture::Survival,
            "Add mobs, items and sounds",
            "Atoll builds a resource pack players accept in Minecraft. No mod needed.",
        ),
        (
            Picture::Lobby,
            "Open the gates",
            "In the lobby, players pick a game with /play. Arenas can start when needed and stop when empty.",
        ),
        (
            Picture::Support,
            "Look after your players",
            "Filter chat, review reports and issue bans. Private /support conversations follow players between servers.",
        ),
    ];
    rsx! {
        section { id: "make", class: "wrap make",
            h2 { "What you can make" }
            ol { role: "list",
                for (picture, heading, body) in steps {
                    li { key: "{heading}",
                        img { src: picture.file(), alt: picture.alt(), width: "96", height: "72", loading: "lazy" }
                        div {
                            h3 { "{heading}" }
                            p { "{body}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn GhostHouse() -> Element {
    rsx! {
        section { id: "ghost-house", class: "night", "data-theme": "dark",
            div { class: "wrap split",
                img { src: Picture::Manor.file(), alt: Picture::Manor.alt(), width: "128", height: "88", loading: "lazy" }
                div {
                    h2 { "Ghost House" }
                    p { "Match each coloured key to its lock and get out before the last heartbeat. Go in alone and the house hunts you. It can hear a key turn from farther away than it can hear you run." }
                    p { class: "origin", "Its rules are written in Rust, with the same toolkit you can use for yours." }
                }
            }
        }
    }
}

#[component]
fn Machine(single: bool) -> Element {
    let memory = memory_gib();
    rsx! {
        section { id: "numbers", class: "wrap machine",
            h2 { "Small enough for one machine" }
            p { "Each Java server you keep ready needs its own memory, even when nobody plays." }
            div { class: "split results",
                figure { class: "chart",
                    figcaption { "The same {COMPARISON_BOTS} bots, less than half the processor time" }
                    p { class: "note", "CPU time per bot per second, including the proxy. Less is better." }
                    dl {
                        for (name, time, series) in [("Atoll", ATOLL_MS, "atoll"), ("Paper with Velocity", PAPER_MS, "paper")] {
                            div { key: "{name}",
                                dt { "{name}" }
                                dd { "{time} ms" }
                                dd { class: "meter {series}", aria_hidden: "true", span {} }
                            }
                        }
                    }
                    p { class: "note",
                        "One round with bots in flat worlds, {COMPARISON_DATE}. With {FEWER_BOTS} bots the gap was smaller."
                        if !single {
                            " " a { href: "numbers.html", "How we measured" }
                        }
                    }
                }
                div { class: "load", id: "load",
                    h3 { "With {PLAYERS} bots" }
                    p { "One desktop computer ran a lobby, {ARENAS} and a survival server for {LOAD_TIME}." }
                    dl {
                        div { dt { "CPU threads" } dd { "{CPU_THREADS}" } }
                        div { dt { "GiB of memory" } dd { "{memory}" } }
                    }
                    p { class: "note", "{MORE_PLAYERS} bots ran on {THREAD_LIMIT} CPU threads. We haven’t tested rented servers." }
                }
            }
            div { class: "split command",
                div {
                    h3 { "One command" }
                    p { "One command starts the network. The first time, it asks you to choose a password for Studio. Without game servers, Atoll used " strong { "{IDLE_MIB} MiB" } " of memory after {IDLE_TIME}." }
                    p { code { "atoll up --friends" } " lets friends in your home network join. For friends elsewhere, your router needs one more step." }
                }
                figure {
                    figcaption { Icon { glyph: Glyph::Terminal, size: 20 } "Terminal · shortened output" }
                    pre {
                        span { aria_hidden: "true", "$ " }
                        code { "atoll up" }
                        samp { "\n\n{READY}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Status(has_repository: bool) -> Element {
    rsx! {
        section { class: "band", id: "status",
            div { class: "wrap status",
                h2 { "Where it stands" }
                p { "Atoll is at an early stage, called pre-alpha. No community has run it yet." }
                div { class: "split",
                    div {
                        h3 { "Works today" }
                        ul {
                            li { "Host on Linux or macOS." }
                            li { "Join with Java Edition {JAVA} only." }
                            li { "Keep a party of friends on the same team." }
                        }
                    }
                    div {
                        h3 { "Not yet" }
                        ul {
                            if !has_repository {
                                li { "You can’t download Atoll yet." }
                            }
                            li { "Existing Java plugins won’t run." }
                            li { "Survival lacks vanilla features such as Nether and End travel." }
                            li { "Banned players can’t appeal yet." }
                        }
                    }
                }
                Questions {}
            }
        }
    }
}

#[component]
fn Questions() -> Element {
    let assistant = format!(
        "{ASSISTANT_NAME}, the AI assistant in Studio, is off by default and needs your own AI provider. It can draft items, mobs and menus, but we have only tested it with prepared answers, not with a real AI. It can’t approve changes or ban players."
    );
    let questions = [
        (
            "What does it cost?",
            "Atoll costs nothing. You pay for the machine, its traffic and its electricity. The optional AI needs your own provider, which may charge you.",
        ),
        (
            "Do I have to write code?",
            "Not for a game from a template. New rules are written in Rust, a programming language.",
        ),
        ("What can the AI do?", assistant.as_str()),
    ];
    rsx! {
        div { id: "questions", class: "questions",
            h3 { "Questions" }
            div {
                for (question, answer) in questions {
                    details { key: "{question}",
                        summary { "{question}" Icon { glyph: Glyph::ChevronDown, size: 20 } }
                        p { "{answer}" }
                    }
                }
                details {
                    summary { "What is Atoll built on?" Icon { glyph: Glyph::ChevronDown, size: 20 } }
                    p {
                        a { href: PUMPKIN, "Pumpkin" }
                        ", an open-source Minecraft server written in Rust. We added games, content and tools for running networks."
                    }
                }
            }
        }
    }
}
