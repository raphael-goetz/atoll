use atoll_ui::{
    Button, ButtonVariant, ControlSize, Glyph, Icon, Section, SectionHeader, Tag, TagTone,
};
use dioxus::prelude::*;

use super::{Chapter, Part, markdown::Article};
use crate::home;

pub(super) const INTRO: &str =
    "Start a Minecraft server, make your first game and invite your friends.";

pub(crate) fn overview(repo: &str, single: bool) -> String {
    if single {
        format!("{repo}/blob/main/docs/SUMMARY.md")
    } else {
        "docs/index.html".into()
    }
}

#[component]
pub(crate) fn Landing(repo: String, single: bool) -> Element {
    rsx! {
        Section { id: "docs", band: true, reveal: false,
            SectionHeader { eyebrow: "Docs", title: "Your first evening", tone: TagTone::Amber, reveal: false }
            {evening("docs/", single.then_some(repo.as_str()))}
            div {
                Button { label: "Read the docs", href: overview(&repo, single), variant: ButtonVariant::Primary, size: ControlSize::Large }
            }
        }
    }
}

fn evening(prefix: &str, single: Option<&str>) -> Element {
    let steps = [
        (
            "quickstart",
            "Try Atoll",
            "Stand in your own lobby.",
            TagTone::Green,
        ),
        (
            "make-a-game",
            "Make a game",
            "Pick a template and play.",
            TagTone::Red,
        ),
        (
            "friends",
            "Let friends in",
            "Share your server address.",
            TagTone::Amber,
        ),
        (
            "backups",
            "Set up backups",
            "Keep a copy of your work.",
            TagTone::Blue,
        ),
    ];
    rsx! {
        ol { class: "evening", role: "list",
            for (i, (slug, title, copy, tone)) in steps.into_iter().enumerate() {
                li {
                    a { href: match single {
                        Some(repo) => format!("{repo}/blob/main/docs/guide/{slug}.md"),
                        None => format!("{prefix}{slug}.html"),
                    },
                        Tag { tone, label: "{i + 1}" }
                        Icon { glyph: Glyph::ArrowRight, size: 20 }
                        strong { "{title}" }
                        span { "{copy}" }
                    }
                }
            }
        }
    }
}

fn search() -> Element {
    rsx! {
        div { class: "doc-search", role: "search",
            label {
                Icon { glyph: Glyph::Search, size: 20 }
                input { r#type: "search", "data-find": "", "data-index": "search.json",
                    placeholder: "Search the docs", aria_label: "Search the docs", autocomplete: "off",
                    aria_controls: "matches", "aria-keyshortcuts": "/",
                }
                kbd { aria_hidden: "true", "/" }
            }
            div { id: "matches", "data-found": "", aria_label: "Search results", role: "region" }
        }
    }
}

pub(super) fn start(parts: &[Part<'_>], repo: &str) -> Element {
    let developer = [
        ("Code tour", "code-tour"),
        ("Make your first change", "first-change"),
        ("Add a game template", "add-a-template"),
        ("Game SDK rules", "game-rules"),
    ];
    rsx! {
        main { class: "wide doc-start", id: "main", tabindex: "-1",
            div { class: "doc-intro",
                Tag { tone: TagTone::Amber, label: "Docs" }
                h1 { "Learn Atoll" }
                p { "{INTRO}" }
                {search()}
            }
            section { class: "first-night",
                h2 { "Your first evening" }
                img { class: "reader-friend", src: "../voyage/figures/helper.png", alt: "", aria_hidden: "true", width: "88", height: "76" }
                {evening("", None)}
            }
            section {
                h2 { "Browse by topic" }
                div { class: "topics",
                    for part in parts {
                        div { class: "topic",
                            h3 {
                                {home::sign(part.sign)}
                                Tag { label: part.name, tone: part.tone }
                            }
                            for page in part.pages.iter().take(4) {
                                a { href: "{page.slug}.html", "{page.label}" }
                            }
                            if part.pages.len() > 4 {
                                details {
                                    summary { "More in {part.name}" Icon { glyph: Glyph::ChevronDown } }
                                    for page in part.pages.iter().skip(4) {
                                        a { href: "{page.slug}.html", "{page.label}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            section { class: "dev-links",
                h2 { {home::sign("map")} "For developers" }
                for (label, slug) in developer {
                    a { href: "{slug}.html", "{label}" Icon { glyph: Glyph::ArrowRight } }
                }
                a { href: repo, "Source code" Icon { glyph: Glyph::ArrowRight } }
            }
        }
    }
}

fn sidebar(parts: &[Part<'_>], current: &str) -> Element {
    rsx! {
        aside { class: "doc-side",
            {search()}
            details { class: "doc-menu",
                summary { "All pages" Icon { glyph: Glyph::ChevronDown } }
                nav { aria_label: "All pages", class: "chapters",
                    a { href: "index.html", "Learn Atoll" }
                    for part in parts {
                        h2 { "{part.name}" }
                        for page in &part.pages {
                            a { href: "{page.slug}.html", aria_current: (current == page.slug).then_some("page"), "{page.label}" }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn pager(
    previous: Option<&Chapter<'_>>,
    next: Option<&Chapter<'_>>,
    repo: &str,
    path: &str,
) -> Element {
    rsx! {
        nav { class: "doc-pager", aria_label: "Continue reading",
            a { href: previous.map_or_else(|| "index.html".to_owned(), |p| format!("{}.html", p.slug)),
                span { Icon { glyph: Glyph::ArrowLeft } "Previous" }
                strong { {previous.map_or("Learn Atoll", |p| p.label)} }
            }
            a { href: next.map_or_else(|| "index.html".to_owned(), |p| format!("{}.html", p.slug)),
                span { "Next" Icon { glyph: Glyph::ArrowRight } }
                strong { {next.map_or("Learn Atoll", |p| p.label)} }
            }
        }
        a { class: "improve", href: "{repo}/blob/main/{path}", "Improve this page" Icon { glyph: Glyph::ArrowRight } }
    }
}

pub(super) fn chapter(
    parts: &[Part<'_>],
    part: &Part<'_>,
    page: &Chapter<'_>,
    article: &Article,
    end: Element,
) -> Element {
    rsx! {
        div { class: "doc-layout",
            {sidebar(parts, page.slug)}
            main { id: "main", tabindex: "-1",
                Tag { tone: part.tone, label: part.name }
                article { class: "prose", {article.body.clone()} }
                {end}
            }
            if !article.sections.is_empty() {
                nav { class: "doc-toc", "data-spy": "", aria_label: "On this page",
                    h2 { "On this page" }
                    // Reading begins with the first part. The reader moves the mark.
                    for (i, (id, heading)) in article.sections.iter().enumerate() {
                        a { href: "#{id}", aria_current: (i == 0).then_some("true"), "{heading}" }
                    }
                }
            }
        }
    }
}
