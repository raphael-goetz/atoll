//! Static guide pages, in the same order as the owner-facing part of the book.

mod layout;
mod markdown;
mod style;
#[cfg(test)]
mod tests;

use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result, ensure};
use atoll_ui::TagTone;
use dioxus::prelude::*;
use serde_json::Value;

use crate::{
    assets::SHOTS,
    config::Publish,
    export::Files,
    home,
    page::{self, Document, repository},
};

pub(crate) use layout::{Landing, overview};
pub(crate) use style::EVENING_CSS;

struct Part<'a> {
    name: &'a str,
    tone: TagTone,
    sign: &'static str,
    pages: Vec<Chapter<'a>>,
}

struct Chapter<'a> {
    slug: &'a str,
    label: &'a str,
}

fn slug(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// The unnumbered Introduction belongs to mdBook. Only the lists in named
/// guide parts above Project are public chapters. Never use an arbitrary
/// summary destination as an input or output path.
fn contents(summary: &str) -> Result<Vec<Part<'_>>> {
    let themes = [
        (TagTone::Green, "title"),
        (TagTone::Red, "arena"),
        (TagTone::Pink, "workshop"),
        (TagTone::Amber, "tern"),
        (TagTone::Blue, "deep"),
    ];
    let mut parts = Vec::new();
    let mut seen = BTreeSet::new();
    for line in summary.lines().map(str::trim) {
        if line == "# Project" {
            ensure!(
                !parts.is_empty() && parts.iter().all(|p: &Part<'_>| !p.pages.is_empty()),
                "Each guide part needs a chapter."
            );
            return Ok(parts);
        }
        if let Some(name) = line.strip_prefix("# ").filter(|name| *name != "Summary") {
            let (tone, sign) = themes
                .get(parts.len())
                .copied()
                .unwrap_or((TagTone::Neutral, "map"));
            parts.push(Part {
                name,
                tone,
                sign,
                pages: Vec::new(),
            });
        } else if let Some(entry) = line
            .strip_prefix("- [")
            .or_else(|| line.strip_prefix("* ["))
        {
            let (label, file) = entry
                .split_once("](guide/")
                .context("Expected a guide link in SUMMARY.md.")?;
            let name = file
                .strip_suffix(".md)")
                .context("Expected Markdown in SUMMARY.md.")?;
            ensure!(
                slug(name) && name != "index" && seen.insert(name) && !label.is_empty(),
                "Invalid or duplicate guide entry: {line}"
            );
            parts
                .last_mut()
                .context("Missing guide part.")?
                .pages
                .push(Chapter { slug: name, label });
        }
    }
    anyhow::bail!("Missing Project boundary in SUMMARY.md.")
}

fn write_page(
    files: &mut Files,
    config: Option<&Publish>,
    name: &str,
    title: &str,
    description: &str,
    main: Element,
) {
    let file = format!("docs/{name}.html");
    let content = rsx! {
        a { class: "ui-skip", href: "#main", "Skip to content" }
        {home::header(repository(config), "../index.html", "index.html", true)}
        {main}
    };
    let html = page::document(
        Document {
            file: &file,
            title: &format!("Atoll Docs · {title}"),
            description,
            prefix: "../",
        },
        content,
        config,
        None,
    );
    files.insert(file, html.into_bytes());
}

pub(crate) fn add(root: &Path, config: Option<&Publish>, files: &mut Files) -> Result<()> {
    let summary =
        fs::read_to_string(root.join("docs/SUMMARY.md")).context("Reading docs/SUMMARY.md")?;
    let parts = contents(&summary)?;
    let repo = repository(config);
    let chapters: Vec<_> = parts
        .iter()
        .flat_map(|part| part.pages.iter().map(move |page| (part, page)))
        .collect();
    let mut index: Vec<Value> = Vec::new();
    write_page(
        files,
        config,
        "index",
        "Learn Atoll",
        layout::INTRO,
        layout::start(&parts, repo),
    );
    for (i, &(part, chapter)) in chapters.iter().enumerate() {
        let path = format!("docs/guide/{}.md", chapter.slug);
        let source =
            fs::read_to_string(root.join(&path)).with_context(|| format!("Reading {path}"))?;
        let article = markdown::render(&source, &parts, repo, part.name, chapter.slug, &mut index)
            .with_context(|| format!("Rendering {path}"))?;
        let previous = i.checked_sub(1).map(|p| chapters[p].1);
        let next = chapters.get(i + 1).map(|pair| pair.1);
        let main = layout::chapter(
            &parts,
            part,
            chapter,
            &article,
            layout::pager(previous, next, repo, &path),
        );
        write_page(
            files,
            config,
            chapter.slug,
            &article.title,
            &article.description,
            main,
        );
    }
    // The style sheet overrules the width attribute. Repeat it here, so that a
    // picture takes its whole place before it arrives.
    let pictures: String = SHOTS
        .iter()
        .map(|(_, _, width, _)| format!(".prose img[width=\"{width}\"] {{ width:{width}px }}\n"))
        .collect();
    files.insert(
        "docs/docs.css".into(),
        format!("{}{pictures}", style::CSS).into_bytes(),
    );
    files.insert("docs/search.json".into(), serde_json::to_vec(&index)?);
    Ok(())
}
