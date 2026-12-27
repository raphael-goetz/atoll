use std::{fs, path::Path};

use anyhow::Result;
use tempfile::tempdir;

use crate::{
    art::{PICTURES, Picture},
    export,
    facts::*,
    page::{self, Page},
};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

fn attributes<'a>(html: &'a str, prefix: &str) -> impl Iterator<Item = &'a str> {
    html.split(prefix)
        .skip(1)
        .map(|s| s.split_once('"').unwrap().0)
}

fn check_document(html: &str) {
    assert!(html.starts_with("<!doctype html>"));
    assert_eq!(html.matches("<h1").count(), 1);
    assert_eq!(html.matches("<main").count(), 1);
    assert!(html.contains("<title>Atoll"));
    assert!(html.contains("name=\"description\""));
    for forbidden in [
        "<script",
        "javascript:",
        "onclick=",
        " onload=",
        "<iframe",
        "<object",
        "src=\"\"",
        "href=\"\"",
    ] {
        assert!(!html.contains(forbidden), "{forbidden}");
    }
    for img in html.split("<img ").skip(1) {
        let tag = img.split_once('>').unwrap().0;
        assert!(
            attributes(tag, "alt=\"").any(|s| !s.trim().is_empty()),
            "{tag}"
        );
    }
    for href in attributes(html, "href=\"") {
        assert!(!href.trim().is_empty() && href != "#");
        if let Some(id) = href.strip_prefix('#') {
            assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1, "{href}");
        }
    }
}

fn configured_link(href: &str) -> bool {
    Some(href) == REPOSITORY
        || Some(href) == SITE
        || CONTACT.is_some_and(|mail| href == format!("mailto:{mail}"))
}

#[test]
fn the_site_has_only_working_local_or_configured_destinations() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path();
    export::directory(root(), path)?;
    let home = fs::read_to_string(path.join("index.html"))?;
    let css = fs::read_to_string(path.join("site.css"))?;
    assert!(home.len() + css.len() < 300_000);
    assert!(home.contains("href=\"#main\""));
    assert!(home.contains("href=\"press.html\""));
    if REPOSITORY.is_none() {
        assert!(home.contains("isn’t public yet"));
        assert!(home.contains("href=\"#status\""));
    }
    assert_eq!(home.matches("<details").count(), 8);
    assert!(home.contains("<ol role=\"list\">"));
    assert_eq!(home.matches("data-variant=\"game\"").count(), 1);
    assert!(home.contains("<header") && home.contains("<nav") && home.contains("<footer"));
    assert!(home.contains(&format!("Studio: {STUDIO}")));
    assert!(home.contains(&format!("Minecraft: {MINECRAFT}")));
    for file in ["index.html", "preview.html", "press.html"] {
        let html = fs::read_to_string(path.join(file))?;
        check_document(&html);
        if SITE.is_none() || file == "preview.html" {
            assert!(html.contains("name=\"robots\" content=\"noindex\""));
            assert!(!html.contains("rel=\"canonical\"") && !html.contains("property=\"og:image\""));
        }
        for url in attributes(&html, "href=\"")
            .filter(|url| !configured_link(url))
            .chain(attributes(&html, "src=\""))
        {
            if SITE.is_some_and(|site| url == format!("{site}/press.html")) {
                continue;
            }
            assert!(!url.contains(':') && !url.starts_with('/'), "{url}");
            if let Some((other, fragment)) = url.split_once('#') {
                if !other.is_empty() {
                    let linked = fs::read_to_string(path.join(other))?;
                    assert!(linked.contains(&format!("id=\"{fragment}\"")), "{url}");
                }
            } else {
                assert!(path.join(url).is_file(), "{url}");
            }
        }
    }
    assert!(!css.contains("@import") && !css.contains("://"));
    let fonts: Vec<_> = attributes(&css, "url(\"").collect();
    assert_eq!(fonts.len(), 4);
    for url in fonts {
        assert!(fs::read(path.join(url))?.starts_with(b"wOF2"));
        assert!(path.join(url).with_file_name("OFL.txt").exists());
    }
    for picture in PICTURES {
        let art = fs::read_to_string(path.join(picture.file()))?;
        assert!(art.contains(&format!("<title>{}</title>", picture.alt())));
        assert!(!art.contains("<script") && !art.contains("href=") && !art.contains("@import"));
        if art.contains("@keyframes") {
            assert!(art.contains("prefers-reduced-motion:no-preference"));
        }
    }
    let press = fs::read_to_string(path.join("press.html"))?;
    assert!(press.contains("href=\"index.html#load\""));
    let load = home
        .split_once("id=\"load\"")
        .unwrap()
        .1
        .split_once("</section>")
        .unwrap()
        .0;
    assert!(load.contains(&format!("What {PLAYERS} players need")));
    for (name, _, colour) in crate::press::LOGOS {
        let vector = fs::read_to_string(path.join(name))?;
        assert!(vector.contains(colour) && vector.contains("<title>Atoll</title>"));
        assert!(vector.contains("ui-mark") && vector.contains("ui-wordmark"));
        assert!(press.contains(&format!("href=\"{name}\"")));
    }
    Ok(())
}

#[test]
fn the_portable_page_embeds_every_asset_and_keeps_its_font_notices() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("offline.html");
    export::single(root(), &path)?;
    let html = fs::read_to_string(path)?;
    check_document(&html);
    assert!(!html.contains("rel=\"stylesheet\""));
    assert!(
        attributes(&html, "href=\"").all(|href| href.starts_with('#') || configured_link(href))
    );
    assert_eq!(
        html.matches("data:image/svg+xml;base64,").count(),
        PICTURES.len()
    );
    assert!(attributes(&html, "src=\"").all(|src| src.starts_with("data:image/svg+xml;base64,")));
    assert_eq!(html.matches("data:font/woff2;base64,").count(), 4);
    assert!(html.matches("SIL OPEN FONT LICENSE").count() >= 4);
    assert!(!html.contains("url(\"fonts/"));
    Ok(())
}

#[test]
fn a_missing_font_preserves_an_existing_handout() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("offline.html");
    fs::write(&path, "last complete copy")?;
    assert!(export::single(dir.path(), &path).is_err());
    assert_eq!(fs::read_to_string(path)?, "last complete copy");
    Ok(())
}

#[test]
fn readme_shows_the_current_network() -> Result<()> {
    let path = "design/network.svg";
    assert!(fs::read_to_string(root().join("README.md"))?.contains(path));
    assert!(
        fs::read_to_string(root().join(path))? == Picture::Map.svg(),
        "run cargo xtask site and copy target/site/network.svg to {path}"
    );
    Ok(())
}

#[test]
fn chart_uses_the_same_scale_and_load_figures_include_their_units() {
    let html = page::render(Page::Home, None, false);
    for value in [ATOLL_MS, PAPER_MS] {
        assert!(html.contains(&format!("{value} ms")));
        assert!(html.contains(&format!(
            "width:{:.3}%",
            100.0 * value / PAPER_MS.max(ATOLL_MS)
        )));
    }
    for text in [
        format!("{IDLE_MIB} MiB"),
        format!("What {PLAYERS} players need"),
        CPU_THREADS.to_string(),
        memory_gib(),
        "GiB of memory".to_owned(),
    ] {
        assert!(html.contains(&text), "{text}");
    }
}

fn luminance(hex: &str) -> f64 {
    let linear = |start| {
        let byte = u8::from_str_radix(&hex[start..start + 2], 16).unwrap();
        let c = f64::from(byte) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(1) + 0.7152 * linear(3) + 0.0722 * linear(5)
}

#[test]
fn site_text_meets_four_and_a_half_and_graphics_meet_three_in_both_themes() {
    // The press kit shows each logo on the other's solid background in both themes.
    let [(_, _, white), (_, _, black)] = crate::press::LOGOS;
    assert!((luminance(white) + 0.05) / (luminance(black) + 0.05) >= 4.5);
    let css = include_str!("../../../design/tokens.css");
    for theme in ["dark", "light"] {
        let block = css
            .split_once(&format!("[data-theme=\"{theme}\"] {{"))
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0;
        let token = |name| {
            let rule = format!("--{name}: ");
            let source = if block.contains(&rule) { block } else { css };
            let value = source
                .split_once(&rule)
                .unwrap()
                .1
                .split_once(';')
                .unwrap()
                .0;
            luminance(value)
        };
        let check = |ink, background, minimum| {
            let a = token(ink);
            let b = token(background);
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= minimum, "{theme} {ink} on {background}: {ratio}");
        };
        for bg in ["canvas", "canvas-band"] {
            for ink in ["text", "muted", "accent", "warning", "success"] {
                check(ink, bg, 4.5);
            }
            check(
                if theme == "dark" {
                    "art-mint"
                } else {
                    "success"
                },
                bg,
                4.5,
            );
        }
        check("edge", "canvas-band", 3.0);
        check("series-2", "canvas-band", 3.0);
        check(
            if theme == "dark" { "text" } else { "on-action" },
            "game-accent",
            4.5,
        );
        for ink in ["art-foam", "art-sun", "art-cloud"] {
            check(ink, "art-depth", 4.5);
        }
        let ocean = crate::style::CSS
            .split_once("--ocean: ")
            .unwrap()
            .1
            .split_once(';')
            .unwrap()
            .0;
        assert!((token("art-foam") + 0.05) / (luminance(ocean) + 0.05) >= 4.5);
    }
}
