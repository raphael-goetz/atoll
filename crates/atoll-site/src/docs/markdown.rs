//! Translate a limited set of CommonMark events to native Dioxus nodes.
//! No HTML fragment supplied by a chapter is ever inserted into the document.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use atoll_ui::{Glyph, Icon};
use dioxus::prelude::*;
use pulldown_cmark::{CodeBlockKind, Event as Md, HeadingLevel, Options, Parser, Tag};
use serde_json::{Value, json};

use super::Part;
use crate::{assets::SHOTS, config};

pub(super) struct Article {
    pub title: String,
    pub description: String,
    pub sections: Vec<(String, String)>,
    pub body: Element,
}

/// pulldown-cmark guarantees balanced start/end events. Keep the children
/// together for captions, the outline and search without reparsing Markdown.
fn siblings<'a>(mut events: &'a [Md<'a>]) -> impl Iterator<Item = (&'a Md<'a>, &'a [Md<'a>])> {
    std::iter::from_fn(move || {
        let (first, rest) = events.split_first()?;
        events = rest;
        if !matches!(first, Md::Start(_)) {
            return Some((first, &rest[..0]));
        }
        let mut depth = 1;
        for (i, event) in rest.iter().enumerate() {
            match event {
                Md::Start(_) => depth += 1,
                Md::End(_) => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                events = &rest[i + 1..];
                return Some((first, &rest[..i]));
            }
        }
        None
    })
}

fn plain(events: &[Md<'_>]) -> String {
    let mut text = String::new();
    for event in events {
        match event {
            Md::Text(s) | Md::Code(s) => text.push_str(s),
            Md::SoftBreak | Md::HardBreak => text.push(' '),
            Md::End(
                pulldown_cmark::TagEnd::Paragraph
                | pulldown_cmark::TagEnd::Item
                | pulldown_cmark::TagEnd::TableCell,
            ) => text.push(' '),
            _ => {}
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn anchor(heading: &str, ids: &mut BTreeSet<String>) -> String {
    let base: String = heading
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect();
    let mut id = base.clone();
    let mut count = 0;
    while !ids.insert(id.clone()) {
        count += 1;
        id = format!("{base}-{count}");
    }
    id
}

pub(super) fn render(
    source: &str,
    parts: &[Part<'_>],
    repo: &str,
    group: &str,
    slug: &str,
    index: &mut Vec<Value>,
) -> Result<Article> {
    let events: Vec<_> = Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    )
    .collect();
    let mut renderer = Renderer {
        parts,
        repo,
        samples: 0,
    };
    let mut title = String::new();
    let mut description = String::new();
    let mut sections = Vec::new();
    let mut ids = BTreeSet::new();
    let mut nodes = Vec::new();
    let mut heading = String::new();
    let mut address = String::new();
    let mut text = String::new();
    let mut blocks = siblings(&events).peekable();
    while let Some((event, children)) = blocks.next() {
        if let Md::Start(Tag::Heading { level, .. }) = event {
            let label = plain(children);
            let id = anchor(&label, &mut ids);
            if !address.is_empty() {
                index.push(
                    json!({"u": address, "t": title, "h": heading, "g": group, "x": text.trim()}),
                );
                text.clear();
            }
            heading = label.clone();
            address = format!("{slug}.html#{id}");
            if *level == HeadingLevel::H1 {
                ensure!(title.is_empty(), "Expected one page title.");
                title = label;
                address = format!("{slug}.html");
                heading.clear();
            } else if *level == HeadingLevel::H2 {
                sections.push((id.clone(), label));
            }
            let content = renderer.nodes(children, 0);
            nodes.push(match level {
                HeadingLevel::H1 => rsx! { h1 { id, {content} } },
                HeadingLevel::H2 => rsx! { h2 { id, {content} } },
                HeadingLevel::H3 => rsx! { h3 { id, {content} } },
                HeadingLevel::H4 => rsx! { h4 { id, {content} } },
                HeadingLevel::H5 => rsx! { h5 { id, {content} } },
                HeadingLevel::H6 => rsx! { h6 { id, {content} } },
            });
        } else {
            let words = plain(children);
            if description.is_empty() && matches!(event, Md::Start(Tag::Paragraph)) {
                description.clone_from(&words);
            }
            text.push_str(&words);
            text.push(' ');
            // A standalone screenshot and its following sentence form one
            // figure. Never absorb a notice, list or heading as a caption.
            if matches!(event, Md::Start(Tag::Paragraph))
                && matches!(children.first(), Some(Md::Start(Tag::Image { .. })))
                && siblings(children).nth(1).is_none()
                && let Some((_, caption)) = blocks.next_if(|(event, body)| {
                    matches!(event, Md::Start(Tag::Paragraph))
                        && matches!(body.first(), Some(Md::Text(_)))
                })
            {
                text.push_str(&plain(caption));
                text.push(' ');
                let picture = renderer.nodes(children, 0);
                let caption = renderer.nodes(caption, 0);
                nodes.push(rsx! { figure { {picture} figcaption { {caption} } } });
            } else {
                nodes.push(renderer.node(event, children, 0));
            }
        }
    }
    ensure!(
        !title.is_empty() && !description.is_empty(),
        "Expected a title and a lead paragraph."
    );
    index.push(json!({"u": address, "t": title, "h": heading, "g": group, "x": text.trim()}));
    Ok(Article {
        title,
        description,
        sections,
        body: rsx! { {nodes.into_iter()} },
    })
}

struct Renderer<'a> {
    parts: &'a [Part<'a>],
    repo: &'a str,
    samples: usize,
}

impl Renderer<'_> {
    fn link(&self, destination: &str) -> Option<String> {
        if config::https(destination) || destination.starts_with('#') {
            return Some(destination.into());
        }
        let (path, suffix) =
            destination.split_at(destination.find('#').unwrap_or(destination.len()));
        if path.is_empty()
            || path.starts_with('/')
            || path.contains([':', '\\'])
            || destination.contains(char::is_control)
        {
            return None;
        }
        let mut components = vec!["docs", "guide"];
        for component in path.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    components.pop()?;
                }
                _ => components.push(component),
            }
        }
        if let ["docs", "guide", file] = components.as_slice()
            && let Some(slug) = file.strip_suffix(".md")
            && self
                .parts
                .iter()
                .flat_map(|group| &group.pages)
                .any(|p| p.slug == slug)
        {
            return Some(format!("{slug}.html{suffix}"));
        }
        if let ["crates", "atoll-site", "pictures", file] = components.as_slice()
            && SHOTS.iter().any(|shot| shot.0 == *file)
        {
            return Some(format!("../{file}"));
        }
        Some(format!(
            "{}/blob/main/{}{suffix}",
            self.repo,
            components.join("/")
        ))
    }

    fn nodes(&mut self, events: &[Md<'_>], depth: usize) -> Element {
        if depth >= 32 {
            return rsx! { {plain(events)} };
        }
        let mut nodes = Vec::new();
        let mut items = siblings(events).peekable();
        while let Some((event, children)) = items.next() {
            // Older bookmarks point at empty anchors in paragraphs, lists
            // and table cells. Recreate only the validated ID as a span.
            if let Md::InlineHtml(open) = event
                && let Some((Md::InlineHtml(close), _)) = items.peek()
                && close.as_ref() == "</a>"
                && let Some(id) = open
                    .strip_prefix("<a")
                    .filter(|s| s.starts_with(char::is_whitespace))
                    .and_then(|s| s.trim_start().strip_prefix("id=\""))
                    .and_then(|s| s.strip_suffix("\">"))
                    .filter(|id| super::slug(id))
            {
                items.next();
                nodes.push(rsx! { span { class: "old-anchor", id } });
            } else {
                nodes.push(self.node(event, children, depth));
            }
        }
        rsx! { {nodes.into_iter()} }
    }

    fn node(&mut self, event: &Md<'_>, children: &[Md<'_>], depth: usize) -> Element {
        let tag = match event {
            Md::Start(tag) => tag,
            Md::Text(t) | Md::Html(t) | Md::InlineHtml(t) => return rsx! { "{t}" },
            Md::Code(t) => return rsx! { code { "{t}" } },
            Md::SoftBreak => return rsx! { " " },
            Md::HardBreak => return rsx! { br {} },
            Md::Rule => return rsx! { hr {} },
            _ => return rsx! {},
        };
        match tag {
            Tag::CodeBlock(kind) => {
                self.samples += 1;
                return sample(kind, children, self.samples);
            }
            Tag::Image { dest_url, .. } => {
                let alt = plain(children);
                if let Some(src) = self.link(dest_url)
                    && let Some(&(_, fallback, width, height)) = SHOTS
                        .iter()
                        .find(|shot| src.strip_prefix("../") == Some(shot.0))
                {
                    let alt = if alt.is_empty() { fallback } else { &alt };
                    return rsx! { img { src, alt, width: "{width}", height: "{height}", loading: "lazy" } };
                }
                return rsx! { "{alt}" };
            }
            Tag::Table(_) => return self.table(children, depth),
            _ => {}
        }
        let body = self.nodes(children, depth + 1);
        match tag {
            Tag::Paragraph => match strong_prefix(children) {
                Some(t) if t.starts_with("You need") => rsx! {
                    p { class: "needs", Icon { glyph: Glyph::Files, size: 20 } {body} }
                },
                Some(t) if t.starts_with("It worked if") => rsx! {
                    p { class: "callout result", Icon { glyph: Glyph::Check, size: 20 } {body} }
                },
                _ => rsx! { p { {body} } },
            },
            Tag::BlockQuote(_) => {
                let prefix = children
                    .strip_prefix(&[Md::Start(Tag::Paragraph)])
                    .and_then(strong_prefix);
                match prefix {
                    Some(t) if t.starts_with("Careful.") => rsx! {
                        aside { class: "callout careful", Icon { glyph: Glyph::Warning, size: 20 } {body} }
                    },
                    Some(t) if t.starts_with("Good to know.") => rsx! {
                        aside { class: "callout tip-box", Icon { glyph: Glyph::Chat, size: 20 } {body} }
                    },
                    _ => rsx! { blockquote { {body} } },
                }
            }
            Tag::List(Some(first)) => rsx! { ol { start: "{first}", {body} } },
            Tag::List(None) => rsx! { ul { {body} } },
            Tag::Item => rsx! { li { {body} } },
            Tag::Strong => rsx! { strong { {body} } },
            Tag::Emphasis => rsx! { em { {body} } },
            Tag::Strikethrough => rsx! { del { {body} } },
            Tag::Link { dest_url, .. } => match self.link(dest_url) {
                Some(href) if !plain(children).is_empty() => rsx! { a { href, {body} } },
                _ => body,
            },
            _ => body,
        }
    }

    fn table(&mut self, events: &[Md<'_>], depth: usize) -> Element {
        let mut head = rsx! {};
        let mut rows = Vec::new();
        for (event, cells) in siblings(events) {
            let header = matches!(event, Md::Start(Tag::TableHead));
            let cells: Vec<_> = siblings(cells)
                .map(|(_, inline)| {
                    let body = self.nodes(inline, depth + 1);
                    if header {
                        rsx! { th { scope: "col", {body} } }
                    } else {
                        rsx! { td { {body} } }
                    }
                })
                .collect();
            let row = rsx! { tr { {cells.into_iter()} } };
            if header {
                head = row;
            } else {
                rows.push(row);
            }
        }
        rsx! {
            div { class: "doc-table", tabindex: "0", role: "region", aria_label: "Table",
                table { thead { {head} } tbody { {rows.into_iter()} } }
            }
        }
    }
}

fn strong_prefix<'a>(events: &'a [Md<'_>]) -> Option<&'a str> {
    match events {
        [Md::Start(Tag::Strong), Md::Text(s), ..] => Some(s),
        _ => None,
    }
}

fn sample(kind: &CodeBlockKind<'_>, children: &[Md<'_>], number: usize) -> Element {
    let language = match kind {
        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or_default(),
        CodeBlockKind::Indented => "",
    };
    let label = match language {
        "sh" | "bash" | "shell" => "Terminal",
        "toml" => "TOML",
        "json" => "JSON",
        "rust" => "Rust",
        "text" | "" => "Output",
        other => other,
    };
    let id = format!("sample-{number}");
    let code: String = children
        .iter()
        .filter_map(|e| match e {
            Md::Text(t) => Some(t.as_ref()),
            _ => None,
        })
        .collect();
    let code = code.strip_suffix('\n').unwrap_or(&code);
    rsx! {
        div { class: "terminal ui-bento-card",
            div { class: "ui-pane-bar",
                Icon { glyph: if label == "Terminal" { Glyph::Terminal } else { Glyph::Files }, size: 20 }
                span { "{label}" }
                if label != "Output" {
                    span { "data-copy-status": "", role: "status", aria_atomic: "true" }
                    button { class: "ui-btn", "data-variant": "secondary", "data-copy": "{id}",
                        "Copy"
                    }
                }
            }
            pre { code { id, "{code}" } }
        }
    }
}
