//! Static Dioxus pages. All controls are links or native disclosures.

use atoll_ui::{
    ASSISTANT_NAME, AtollWordmark, Button, ButtonVariant, ControlSize, Footer, Glyph, Icon,
    IslandMark,
};
use dioxus::prelude::*;

use crate::{
    art::{Picture, STOPS},
    facts::*,
};

const TITLE: &str = "Atoll · Make Minecraft networks affordable again";
const INTRO: &str = "Atoll is a free game maker and server platform for Minecraft Java Edition, all in one program.";
const LEGAL: &str = "Atoll is not affiliated with Mojang or Microsoft.";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Page {
    Home,
    Preview,
    Press,
}

pub(crate) fn render(page: Page, inline: Option<&str>, has_photo: bool) -> String {
    let preview = page == Page::Preview;
    let body = dioxus::ssr::render_element(rsx! {
        if preview {
            main { class: "preview",
                div {
                    Brand {}
                    Headline {}
                    p { "{INTRO}" }
                }
                Sea {}
            }
        } else if page == Page::Press {
            crate::press::Press {}
            Footer { brand: rsx! { Brand {} }, columns: vec![], legal: LEGAL, reveal: false }
        } else {
            a { class: "ui-skip", href: "#main", "Skip to content" }
            header { class: "mast wide",
                Brand {}
                nav { aria_label: "On this page",
                    a { href: "#make", "What you can make" }
                    a { href: "#ghost-house", "Ghost House" }
                    a { href: "#questions", "Questions" }
                }
                a { class: "stage", href: "#status", "Pre-alpha" }
            }
            main { id: "main", tabindex: "-1",
                Hero {}
                Bill {}
                Make {}
                GhostHouse {}
                Command {}
                Load {}
                Status {}
                Questions {}
            }
            Footer {
                brand: rsx! {
                    Brand {}
                    if inline.is_none() {
                        a { href: "press.html", "Press kit" }
                    }
                },
                columns: vec![], legal: LEGAL, reveal: false
            }
        }
    });
    let theme = if preview { "dark" } else { "system" };
    let heading = escape(if page == Page::Press {
        "Atoll press kit"
    } else {
        TITLE
    });
    let description = escape(INTRO);
    let links = metadata(page, SITE, has_photo);
    // Only the renderer's own stylesheet and checked font notices are raw CSS.
    let style = match inline {
        Some(css) => format!("<style>{css}</style>"),
        None => r#"<link rel="stylesheet" href="site.css">"#.to_owned(),
    };
    format!(
        r#"<!doctype html>
<html lang="en" data-theme="{theme}"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark light">
<title>{heading}</title>
<meta name="description" content="{description}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="Atoll">
<meta property="og:title" content="{heading}">
<meta property="og:description" content="{description}">
{links}
{style}
</head><body class="ui site">{body}</body></html>
"#
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn metadata(page: Page, site: Option<&str>, has_photo: bool) -> String {
    let Some(site) = site.filter(|_| page != Page::Preview) else {
        return r#"<meta name="robots" content="noindex">"#.to_owned();
    };
    let base = escape(site.trim_end_matches('/'));
    let suffix = if page == Page::Press {
        "/press.html"
    } else {
        ""
    };
    let mut links = format!(
        r#"<link rel="canonical" href="{base}{suffix}">
<meta property="og:url" content="{base}{suffix}">"#
    );
    if has_photo {
        let alt = escape(Picture::Map.alt());
        links.push_str(&format!(
            r#"
<meta property="og:image" content="{base}/preview.webp">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="{alt}">
<meta name="twitter:card" content="summary_large_image">"#
        ));
    }
    links
}

#[test]
fn metadata_escapes_values_and_only_names_available_pages_and_photos() {
    assert_eq!(escape("<&>\"'"), "&lt;&amp;&gt;&quot;&#39;");
    assert!(!metadata(Page::Home, Some("/site"), false).contains("og:image"));
    let press = metadata(Page::Press, Some("/site/"), true);
    assert!(press.contains("href=\"/site/press.html\""));
    assert!(press.contains("content=\"/site/preview.webp\""));
    assert!(metadata(Page::Preview, Some("/site"), true).contains("noindex"));
}

#[component]
pub(crate) fn Brand() -> Element {
    rsx! {
        span { class: "brand",
            IslandMark { size: 32 }
            AtollWordmark { size: 24 }
        }
    }
}

#[component]
fn Headline() -> Element {
    rsx! {
        h1 {
            "Make Minecraft "
            span { "networks " }
            span { class: "promise", "affordable again" }
        }
    }
}

#[component]
fn Sea() -> Element {
    rsx! {
        figure { class: "sea",
            img { src: Picture::Map.file(), alt: Picture::Map.alt(), width: "320", height: "224" }
            figcaption {
                for (_, label, x, y) in STOPS {
                    span {
                        key: "{label}",
                        style: format!("left:{}%;top:{}%", f64::from(x) / 3.2, f64::from(y) / 2.24),
                        "{label}"
                    }
                }
            }
        }
    }
}

#[component]
fn Hero() -> Element {
    let (label, destination) = match REPOSITORY {
        Some(repo) => ("View the repository", repo),
        None => ("Where it stands", "#status"),
    };
    rsx! {
        section { class: "wide hero",
            div { class: "opening",
                Headline {}
                p { "{INTRO}" }
                div { class: "actions",
                    Button { label, href: destination, size: ControlSize::Large, variant: ButtonVariant::Game }
                    a { href: "#numbers", "See the numbers" Icon { glyph: Glyph::ArrowDown, size: 18 } }
                }
            }
            Sea {}
        }
    }
}

#[component]
fn Bill() -> Element {
    rsx! {
        section { id: "numbers", class: "band",
            div { class: "wrap split",
                div {
                    h2 { "Why good networks close" }
                    p { "A good network can close because the hosting bill stays high between busy nights. Every Java server keeps memory for itself. Spare servers multiply that cost even when the lobby is empty." }
                    p { "Atoll can stop empty arenas until someone queues. We also measured how much CPU time it takes to play." }
                }
                figure { class: "chart",
                    figcaption { "CPU time per player-second behind a proxy with {COMPARISON_BOTS} test players" }
                    dl {
                        for (name, time) in [("Atoll", ATOLL_MS), ("Paper with Velocity", PAPER_MS)] {
                            div { key: "{name}",
                                dt { "{name}" }
                                dd { "{time} ms" }
                                dd { class: "meter", aria_hidden: "true",
                                    span { style: format!("width:{:.3}%", time / PAPER_MS.max(ATOLL_MS) * 100.0) }
                                }
                            }
                        }
                    }
                    p { class: "note", "We ran {ROUNDS} on the same computer with the same bots, flat worlds and a view distance of {VIEW_DISTANCE}." }
                }
            }
        }
    }
}

#[component]
fn Make() -> Element {
    let support = format!(
        "Your team can filter chat, review reports and issue bans. Even a muted player can ask for help with /support and keep the conversation when they switch servers. {ASSISTANT_NAME}, the optional AI assistant, can suggest a change but cannot approve it."
    );
    let steps = [
        (
            Picture::Arena,
            "Make a game",
            "Start with a template in Studio, the web app. Set the kits, the timer and what it takes to win. Bots have to prove they can win before you can publish, even if all you changed was a kit.",
        ),
        (
            Picture::Survival,
            "Add your own mobs, items and sounds",
            "Atoll builds a resource pack for your players. They accept it in the game without installing a mod. Change the look of a sword and a player can see it change in their hand.",
        ),
        (
            Picture::Lobby,
            "Open the gates",
            "The proxy brings players to your lobby and shows them their place in the queue when a game fills up. If your machine has room, Atoll can start more servers. Even a game with no servers running can wake up when a player queues.",
        ),
        (
            Picture::Support,
            "Look after your players",
            support.as_str(),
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
                    p { class: "origin", "We built our first game with the same tools you can use to make yours." }
                }
            }
        }
    }
}

#[component]
fn Command() -> Element {
    rsx! {
        section { class: "wrap split command",
            div {
                h2 { "One command" }
                p { "Start a lobby server, a proxy with a waiting room and Studio on the same machine. The same program runs your game servers." }
                p { "In our test the idle platform used " strong { "{IDLE_MIB} MiB" } " {IDLE_TIME} after startup, with no game servers running." }
            }
            figure {
                figcaption { Icon { glyph: Glyph::Terminal, size: 20 } "Terminal · shortened output" }
                pre {
                    span { aria_hidden: "true", "$ " }
                    code { "atoll up" }
                    samp { "\n\nAtoll is ready\nStudio: {STUDIO}\nMinecraft: {MINECRAFT}" }
                }
            }
        }
    }
}

#[component]
fn Load() -> Element {
    let memory = memory_gib();
    rsx! {
        section { class: "band load", id: "load",
            div { class: "wrap",
                h2 { "What {PLAYERS} players need" }
                p { "We ran a lobby, {ARENAS} and a survival server with {PLAYERS} test players on a desktop computer for {LOAD_TIME}." }
                dl {
                    div { dt { "CPU threads" } dd { "{CPU_THREADS}" } }
                    div { dt { "GiB of memory" } dd { "{memory}" } }
                }
                p { "{MORE_PLAYERS} test players also ran on {THREAD_LIMIT} CPU threads. We haven’t tested a rented server yet." }
            }
        }
    }
}

#[component]
fn Status() -> Element {
    rsx! {
        section { id: "status", class: "wrap status",
            h2 { "Where it stands" }
            p {
                if let Some(repo) = REPOSITORY {
                    a { href: repo, "View the repository" }
                } else {
                    "Atoll is in pre-alpha and isn’t public yet. No community has run a network on it."
                }
                if let Some(contact) = CONTACT {
                    " " a { href: "mailto:{contact}", "Contact the team" }
                }
                if let Some(line) = LICENCE { " {line}" }
            }
            div { class: "split",
                div {
                    h3 { "Works today" }
                    ul {
                        li { "Start a network on Linux or macOS." }
                        li { "Build a game from a template and test it with bots." }
                        li { "Publish a resource pack and answer players in Studio." }
                    }
                }
                div {
                    h3 { "What doesn’t work yet" }
                    ul {
                        li { "Bukkit and Paper plugins don’t run on Atoll." }
                        li { "Only Minecraft Java Edition {JAVA} can join." }
                        li { "A banned player can’t appeal inside the game." }
                    }
                }
            }
        }
    }
}

#[component]
fn Questions() -> Element {
    let version = format!("Minecraft Java Edition {JAVA} only. Bedrock players can’t join.");
    let assistant = format!(
        "{ASSISTANT_NAME} is off by default. If you turn it on, it can draft an item, mob or menu using your permissions. It can’t approve its own changes or ban someone on its own."
    );
    let access = if REPOSITORY.is_some() {
        "The repository is linked under Where it stands."
    } else {
        "Atoll is still private. There’s no public release date yet."
    };
    let questions = [
        (
            "What does it cost?",
            "Atoll is free. You pay for the machine, traffic and electricity.",
        ),
        (
            "Do players need a mod?",
            "No. They can accept your resource pack in Minecraft to see custom models and hear your sounds.",
        ),
        (
            "Can I keep my Paper plugins?",
            "No. You’ll need to replace what they do with Atoll games and content.",
        ),
        ("Which Minecraft version?", version.as_str()),
        (
            "Where does it run?",
            "On your own Linux or macOS machine. You don’t need a separate database or a container service.",
        ),
        (
            "Do I have to write code?",
            "You can change a template’s kits, timers and objectives in Studio. For new game rules, you write Rust.",
        ),
        (
            "What can the AI do, and what can’t it do?",
            assistant.as_str(),
        ),
        ("When can I try it?", access),
    ];
    rsx! {
        section { id: "questions", class: "wrap questions",
            h2 { "Questions" }
            div {
                for (question, answer) in questions {
                    details { key: "{question}",
                        summary { "{question}" Icon { glyph: Glyph::ChevronDown, size: 20 } }
                        p { "{answer}" }
                    }
                }
            }
        }
    }
}
