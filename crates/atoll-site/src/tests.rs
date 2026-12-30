mod docs;

use std::{
    collections::BTreeSet,
    fs,
    io::{Cursor, Read},
    path::Path,
};

use anyhow::Result;
use tempfile::tempdir;

use crate::{
    art::{PICTURES, Picture},
    assets::SHOTS,
    audit, config, export,
    facts::*,
    home::PUMPKIN,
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
            attributes(tag, "alt=\"")
                .any(|s| !s.trim().is_empty()
                    || (s.is_empty() && tag.contains("aria-hidden=\"true\""))),
            "image missing alternative text"
        );
    }
    for href in attributes(html, "href=\"") {
        assert!(!href.trim().is_empty() && href != "#");
        if let Some(id) = href.strip_prefix('#') {
            assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1, "{href}");
        }
    }
}

#[test]
fn the_site_has_only_working_local_or_configured_destinations() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("site");
    export::directory(root(), &path)?;
    let home = fs::read_to_string(path.join("index.html"))?;
    let css = fs::read_to_string(path.join("site.css"))?;
    assert!(home.len() + css.len() < 300_000);
    assert!(home.contains("href=\"#main\""));
    assert!(home.contains("href=\"press.html\""));
    assert!(home.contains("Preview. Not published."));
    assert!(home.contains(page::REPOSITORY) && home.contains("Get the code"));
    assert!(home.contains("href=\"#chart\"") && home.contains("Works today"));
    assert_eq!(home.matches("<section").count(), 14);
    assert!(home.contains("href=\"docs/index.html\"") && home.contains("Your first evening"));
    assert!(home.contains("href=\"docs/tern.html#use-your-own-ai-client\""));
    assert!(home.find("id=\"docs\"") < home.find("id=\"questions\""));
    assert_eq!(home.matches("<details").count(), 12);
    assert!(home.contains("Coming next") && home.contains("Can I use Paper plugins?"));
    let (_, chart) = home.split_once("Works today").unwrap();
    let (today, later) = chart.split_once("Coming next").unwrap();
    assert!(today.contains("Ban appeals on the web"));
    assert!(!later.contains("Ban appeals on the web"));
    assert!(path.join("docs/ban-appeals.html").is_file());
    for (number, title) in [
        (4, "Manage it in Studio"),
        (5, "Make a game without code"),
        (8, "Ready-made downloads"),
        (7, "The Nether and the End"),
        (9, "Ban appeals on the web"),
    ] {
        let marker = format!("data-say=\"chart:look={number}\"");
        let (_, button) = home.split_once(&marker).unwrap();
        assert!(button.split_once("</button>").unwrap().0.contains(title));
    }
    assert!(home.contains("Start another game") && home.contains("Stop Ring"));
    assert!(home.contains("Back up now") && home.contains("Backup complete."));
    assert!(home.contains(PUMPKIN) && home.contains("Nether") && home.contains("End"));
    assert_eq!(home.matches("href=\"numbers.html\"").count(), 2);
    assert!(home.contains("class=\"belt\""));
    assert_eq!(
        attributes(&home, "data-show=\"").collect::<Vec<_>>(),
        ["title", "arena", "workshop", "map", "tern", "deep"]
    );
    assert_eq!(
        attributes(&home, "data-view=\"").collect::<Vec<_>>(),
        [
            "title", "raise", "arena", "workshop", "map", "tern", "deep", "chart", "dawn"
        ]
    );
    for (name, _, _, _) in crate::home::STAGE {
        let target = if name == "title" { "raise" } else { name };
        let caption = format!("caption-{name}");
        assert_eq!(
            home.matches(&format!("aria-describedby=\"{caption}\""))
                .count(),
            2
        );
        let tag = home
            .split("<a ")
            .filter_map(|anchor| anchor.split_once('>'))
            .map(|(tag, _)| tag)
            .find(|tag| tag.contains(&format!("id=\"{caption}\"")))
            .unwrap();
        assert!(tag.contains(&format!("href=\"#{target}\"")));
    }
    assert_eq!(home.matches("aria-live=\"polite\"").count(), 2);
    assert_eq!(home.matches("data-copy=\"").count(), 1);
    assert!(!css.contains(".ui-number:not(:hover"));
    assert!(!css.contains(".ui-number > .ui-btn{display:none"));
    for field in ["target", "rounds", "runs"] {
        let binding = format!("id=\"{field}\" data-say=\"arena:{field}\"");
        assert!(home.contains(&binding), "{binding}");
        assert_eq!(
            home.matches(&format!("aria-controls=\"{field}\"")).count(),
            2
        );
    }
    assert!(home.contains(r#"id="cut" data-say="map:cut" aria-valuetext="Roofs on""#));
    assert!(home.contains(r#"class="ui-slider-reading" aria-hidden="true">Roofs on</span>"#));
    assert!(home.contains(r#"class="static note">Roofs on</p>"#));
    assert!(home.contains("id=\"player-search\" data-search"));
    assert!(home.contains("data-bot-status") && home.contains("data-copy-status"));
    assert_eq!(home.matches("name=\"colour\"").count(), 13);
    assert_eq!(home.matches("type=\"radio\"").count(), 19);
    assert!(home.contains("data-search") && home.contains("data-paint"));
    assert!(home.contains("data-view=\"title\"") && !home.contains("<canvas"));
    assert_eq!(home.matches("data-variant=\"game\"").count(), 1);
    assert!(home.contains("<header") && home.contains("<nav") && home.contains("<footer"));
    assert!(home.contains("cargo run --locked -p atoll -- up --friends"));
    for file in ["index.html", "press.html", "numbers.html", "licenses.html"] {
        let html = fs::read_to_string(path.join(file))?;
        check_document(&html);
        assert!(html.contains("name=\"robots\" content=\"noindex\""));
        assert!(!html.contains("rel=\"canonical\"") && !html.contains("property=\"og:image\""));
        for font in page::PIXEL_FONTS {
            assert!(html.contains(&format!("rel=\"preload\" href=\"{font}\" as=\"font\"")));
        }
        assert!(html.contains(&format!(
            "href=\"{}\" as=\"font\" type=\"font/woff2\" media=\"(scripting:enabled)\"",
            page::TEXT_FONT
        )));
        assert!(!html.contains(" style="));
        assert!(html.contains(page::LEGAL) && html.contains("Preview. Not published."));
        for url in attributes(&html, "href=\"")
            .filter(|url| ![PUMPKIN, page::REPOSITORY].contains(url))
            .chain(attributes(&html, "srcset=\""))
            .chain(attributes(&html, "src=\""))
        {
            assert!(!url.contains(':') && !url.starts_with('/'), "{url}");
            if let Some((other, fragment)) = url.split_once('#') {
                if !other.is_empty() {
                    let linked = fs::read_to_string(path.join(other))?;
                    assert!(linked.contains(&format!("id=\"{fragment}\"")), "{url}");
                }
            } else {
                let file = url.split_once("?v=").map_or(url, |(file, _)| file);
                assert!(path.join(file).is_file(), "{url}");
            }
        }
    }
    assert!(!css.contains("@import") && !css.contains("://"));
    let fonts: Vec<_> = attributes(&css, "url(\"").collect();
    assert_eq!(fonts.len(), 3);
    assert!(!css.contains("fonts/notosansmono/") && !path.join("fonts/notosansmono").exists());
    assert!(css.len() <= 60_000);
    // A partial selector at the end of one excerpt would swallow the next.
    assert!(css.contains("\n.ui-media-frame{"));
    assert!(!css.contains(".ui-item-slot:disabled"));
    for url in fonts {
        assert!(fs::read(path.join(url))?.starts_with(b"wOF2"));
        assert!(path.join(url).with_file_name("OFL.txt").exists());
    }
    for picture in PICTURES {
        let art = fs::read_to_string(path.join(picture.file()))?;
        assert!(art.contains(&format!("<title>{}</title>", picture.alt())));
        assert!(!art.contains("<script") && !art.contains("href=") && !art.contains("@import"));
        assert!(!art.contains("infinite"), "{} never rests", picture.file());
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
    assert!(load.contains(&format!("{PLAYERS} bots")));
    assert!(press.contains(&format!("With {PLAYERS} bots")));
    assert!(home.contains(&format!("A separate test with {COMPARISON_BOTS} bots")));
    {
        let shots = attributes(&press, "src=\"")
            .filter(|file| file.ends_with(".webp"))
            .collect::<Vec<_>>();
        assert_eq!(
            shots,
            [
                "studio-home.webp",
                "studio-new-game.webp",
                "studio-map.webp"
            ]
        );
    }
    assert_eq!(
        attributes(&home, "src=\"")
            .filter(|src| src.ends_with(".webp"))
            .collect::<Vec<_>>(),
        [SHOTS[0].0; 2]
    );
    // The picture opens large on the page, and as a file without scripts.
    let (page, large) = home.split_once("<dialog ").unwrap();
    let (large, _) = large.split_once("</dialog>").unwrap();
    assert!(page.contains(&format!(
        "<a href=\"{}\" data-opens=\"studio-picture\"",
        SHOTS[0].0
    )));
    assert!(large.contains("id=\"studio-picture\"") && !large.contains(" open"));
    assert!(large.contains(&format!("src=\"{}\"", SHOTS[0].0)) && large.contains("Close</button>"));
    for (file, alt, width, height) in SHOTS {
        assert!(press.contains(&format!("download=\"{file}\"")));
        let page = if file == SHOTS[0].0 { &home } else { &press };
        assert!(page.contains(&format!("href=\"{file}\"")));
        let tag = page
            .split_once(&format!("src=\"{file}\""))
            .unwrap()
            .1
            .split_once('>')
            .unwrap()
            .0;
        assert!(tag.contains(alt));
        assert!(tag.contains("loading=\"lazy\""));
        assert!(tag.contains(&format!("width=\"{width}\" height=\"{height}\"")));
    }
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
    // The handout cannot link to the method, so it carries the main limits.
    assert!(html.contains("bots in flat worlds"));
    assert!(html.contains(&format!("{}/blob/main/docs/SUMMARY.md", page::REPOSITORY)));
    for chapter in ["quickstart", "make-a-game", "friends", "backups"] {
        assert!(html.contains(&format!(
            "{}/blob/main/docs/guide/{chapter}.md",
            page::REPOSITORY
        )));
    }
    assert!(html.contains("through MCP"));
    assert!(!html.contains("href=\"docs/"));
    assert!(html.contains(&format!(
        "With {FEWER_BOTS} bots, Atoll used {FEWER_ATOLL_MS} ms"
    )));
    assert!(
        attributes(&html, "href=\"").all(|href| href.starts_with('#')
            || href.starts_with("data:")
            || href.starts_with(&format!("{}/blob/main/docs/", page::REPOSITORY))
            || [PUMPKIN, page::REPOSITORY].contains(&href))
    );
    assert_eq!(html.matches("data:image/svg+xml;base64,").count(), 1);
    // Six choices, eight supporting scenes, five figures and the footer still.
    assert_eq!(
        attributes(&html, "src=\"")
            .filter(|src| src.starts_with("data:image/png;base64,"))
            .count(),
        6 + 8 + 5 + 1
    );
    assert_eq!(html.matches("data:image/webp;base64,").count(), 1);
    assert!(!html.contains("<dialog") && !html.contains("data-opens"));
    assert!(attributes(&html, "src=\"").all(|src| src.starts_with("data:image/")));
    // The file brings its three fonts along, so there is nothing to preload.
    assert_eq!(html.matches("data:font/woff2;base64,").count(), 3);
    assert!(!html.contains("rel=\"preload\""));
    assert!(html.matches("SIL OPEN FONT LICENSE").count() >= 3);
    assert!(!html.contains("url(\"fonts/"));
    Ok(())
}

/// An open docs page exchanges the text only as long as the look is the same.
#[test]
fn another_look_gives_the_style_sheets_another_address() -> Result<()> {
    let page = |site: &str, docs: &str| -> Result<String> {
        let sheets =
            r#"<link rel="stylesheet" href="../site.css"><link rel="stylesheet" href="docs.css">"#;
        let mut files = export::Files::from([
            ("site.css".into(), site.into()),
            ("docs/docs.css".into(), docs.into()),
            (
                "docs/page.html".into(),
                format!("<head>{sheets}</head><p>Edit docs.css\"></p>").into(),
            ),
        ]);
        export::version_sheets(&mut files)?;
        Ok(String::from_utf8(files.remove("docs/page.html").unwrap())?)
    };
    let first = page("a", "b")?;
    assert_eq!(first, page("a", "b")?);
    assert_eq!(first.matches("?v=").count(), 2);
    assert!(first.ends_with("<p>Edit docs.css\"></p>"));
    for other in [page("new", "b")?, page("a", "new")?] {
        assert_ne!(first, other);
    }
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
fn press_kit_offers_the_current_network() -> Result<()> {
    let files = export::build(root(), None, Vec::new())?;
    assert_eq!(files[Picture::Map.file()], Picture::Map.svg().as_bytes());
    assert!(std::str::from_utf8(&files["press.html"])?.contains("download=\"network.svg\""));
    Ok(())
}

#[test]
fn chart_uses_the_same_scale_and_load_figures_include_their_units() {
    let html = page::render(Page::Home, None, None).unwrap();
    assert!(html.contains("CPU time per bot per second, including each proxy. Lower is better."));
    assert!(html.contains(&format!(
        "One round with bots in flat worlds on a desktop computer, {COMPARISON_DATE}. With {FEWER_BOTS} bots, Atoll used {FEWER_ATOLL_MS} ms and Paper with Velocity used {FEWER_PAPER_MS} ms."
    )));
    for value in [ATOLL_MS, PAPER_MS] {
        assert!(html.contains(&format!("{value} ms")));
        assert!(page::positions().contains(&format!(
            "width:{:.3}%",
            100.0 * value / PAPER_MS.max(ATOLL_MS)
        )));
    }
    for text in [
        format!("{PLAYERS} bots"),
        format!("{COMPARISON_BOTS} bots"),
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
fn site_text_meets_four_and_a_half_and_graphics_meet_three() {
    // The press kit shows each logo on the other's solid background.
    let [(_, _, white), (_, _, black)] = crate::press::LOGOS;
    assert!((luminance(white) + 0.05) / (luminance(black) + 0.05) >= 4.5);
    let css = include_str!("../../../design/tokens.css");
    let block = css
        .split_once("[data-theme=\"dark\"] {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    let token = |name: &str| {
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
    let check = |ink: &str, background: &str, minimum| {
        let a = token(ink);
        let b = token(background);
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(ratio >= minimum, "{ink} on {background}: {ratio}");
    };
    for bg in ["canvas", "canvas-band"] {
        for ink in ["text", "muted", "accent", "warning", "success"] {
            check(ink, bg, 4.5);
        }
        check("art-mint", bg, 4.5);
    }
    check("edge", "canvas-band", 3.0);
    check("series-2", "canvas-band", 3.0);
    check("text", "game-accent", 4.5);
    for ink in ["art-foam", "art-sun", "art-cloud"] {
        check(ink, "art-depth", 4.5);
    }
    for ground in ["canvas", "canvas-band", "card", "raised", "selected"] {
        for ink in ["text", "muted", "accent"] {
            check(ink, ground, 4.5);
        }
        check("edge", ground, 3.0);
    }
    for tone in ["green", "red", "pink", "blue", "yellow", "amber", "neutral"] {
        check(&format!("on-tag-{tone}"), &format!("tag-{tone}"), 4.5);
    }
    for action in ["action", "action-hover", "action-pressed"] {
        check("on-action", action, 4.5);
    }
}

// Reserved test domains only. The address prefix exercises nested 404 paths.
const COMPLETE: &str = r#"
address = "https://isles.test/atoll"
email = "team@isles.test"
repository = "https://source.isles.test/code"
licence = "Test distribution"
[join]
label = "Join the test"
link = "https://join.isles.test/invite"
[host]
name = "Harbour & Bay"
privacy = "https://harbour.test/privacy?a=1&b=2"
[operator]
name = "Test Crew"
[imprint]
address = ["Jetty Square", "Test Harbour"]
"#;

fn configure(dir: &Path, content: &str) -> Result<config::Publish> {
    let path = dir.join("publish.toml");
    fs::write(&path, content)?;
    let mut errors = Vec::new();
    let config = config::read(&path, &mut errors);
    assert!(errors.is_empty(), "{errors:?}");
    Ok(config.unwrap())
}

#[test]
fn the_copyable_build_is_the_readme_quickstart() -> Result<()> {
    let html = page::render(Page::Home, None, None)?;
    let terminal_text = |markup: &str| {
        markup
            .replace(r#"<span class="clone">"#, "")
            .replace(r#"<span class="endpoint">"#, "")
            .replace("<span>", "")
            .replace("</span>", "")
    };
    let output = html
        .split_once("<samp>")
        .unwrap()
        .1
        .split_once("</samp>")
        .unwrap()
        .0;
    assert_eq!(terminal_text(output), format!("\n\n{READY}"));
    let build = html
        .split_once("<code id=\"fetch-source\">")
        .unwrap()
        .1
        .split_once("</code>")
        .unwrap()
        .0;
    assert!(build.starts_with(&format!(
        r#"<span class="clone">git clone <span>{}</span></span>"#,
        page::REPOSITORY
    )));
    let build = terminal_text(build);
    let readme = fs::read_to_string(root().join("README.md"))?;
    assert_eq!(build.lines().count(), 5);
    assert!(readme.contains(&format!("\n{build}\n")));
    assert!(html.contains("at least 12 characters") && html.contains("http://127.0.0.1:8080/"));
    assert!(html.contains("127.0.0.1:25565") && html.contains("<code>owner</code>"));
    Ok(())
}

#[test]
fn repository_customizes_both_buttons_footer_and_build_command_independently_of_the_invitation()
-> Result<()> {
    let tmp = tempdir()?;
    for has_repository in [false, true] {
        for has_invitation in [false, true] {
            let mut config = configure(tmp.path(), COMPLETE)?;
            if !has_repository {
                config.repository = None;
            }
            if !has_invitation {
                config.join = None;
            }
            let home = page::render(Page::Home, Some(&config), None)?;
            let hero = home.split_once("</section>").unwrap().0;
            let actions = hero.split_once("class=\"actions\"").unwrap().1;
            assert_eq!(actions.matches("data-variant=\"game\"").count(), 1);
            assert_eq!(actions.contains("Join the test"), has_invitation);
            assert!(actions.contains("Look around") && actions.contains("Build Atoll"));
            assert!(actions.contains("href=\"#build\"") && actions.contains("href=\"#chart\""));
            assert_eq!(hero.matches(">Get the code<").count(), 1);
            let address = if has_repository {
                "https://source.isles.test/code"
            } else {
                page::REPOSITORY
            };
            assert_eq!(home.matches(&format!("href=\"{address}\"")).count(), 3);
            assert!(!actions.contains(address));
            assert!(
                home.contains("git clone") && home.contains("cargo run --locked -p atoll -- up")
            );
            assert_eq!(home.matches(address).count(), 4);
            assert!(
                home.contains("Build and start Atoll") && home.contains("Ready-made downloads")
            );
            let press = page::render(Page::Press, Some(&config), None)?;
            assert!(press.contains("Build it from source"));
        }
    }
    Ok(())
}

#[test]
fn publication_installs_a_self_contained_directory_and_matching_zip() -> Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("output");
    let source = tmp.path().join("publish.toml");
    let config = configure(tmp.path(), COMPLETE)?;
    export::publish(root(), &source, &target)?;
    let dir = target.join("publish");
    let bytes = fs::read(target.join("atoll-site.zip"))?;
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes))?;
    let files = export::build(root(), Some(&config), Vec::new())?;
    assert_eq!(files.len(), zip.len());
    for (name, expected) in &files {
        assert!(!name.ends_with(".toml"));
        let mut contents = Vec::new();
        zip.by_name(name)?.read_to_end(&mut contents)?;
        assert!(
            &contents == expected && fs::read(dir.join(name))? == contents,
            "{name}"
        );
    }
    let read = |file: &str| fs::read_to_string(dir.join(file));
    let sitemap = read("sitemap.xml")?;
    let robots = read("robots.txt")?;
    assert!(!robots.contains("Disallow"));
    assert!(robots.contains(&format!("Sitemap: {}/sitemap.xml", config.address)));
    for page in [
        Page::Home,
        Page::Press,
        Page::Numbers,
        Page::Licenses,
        Page::Privacy,
        Page::Imprint,
        Page::Missing,
    ] {
        let html = read(page.file())?;
        check_document(&html);
        assert!(html.contains(page::LEGAL));
        for forbidden in [
            "TODO",
            "Preview. Not published.",
            " style=",
            "<style",
            "unsafe-inline",
        ] {
            assert!(
                !html.contains(forbidden),
                "{} contains {forbidden}",
                page.file()
            );
        }
        let canonical = page.canonical(&config);
        assert!(html.contains(&format!("rel=\"canonical\" href=\"{canonical}\"")));
        assert_eq!(
            sitemap.contains(&format!("<loc>{canonical}</loc>")),
            !matches!(page, Page::Missing | Page::Imprint | Page::Privacy)
        );
        assert_eq!(
            html.contains("<meta name=\"robots\" content=\"noindex\">"),
            page.personal(),
            "{}",
            page.file()
        );
        for text in [
            "icon.svg",
            "apple-touch-icon.png",
            "favicon.png",
            "favicon-16.png",
            "icon-512.png",
            "og:image:alt\" content=\"Atoll. Make Minecraft networks affordable again.\"",
            "twitter:image:alt\" content=\"Atoll. Make Minecraft networks affordable again.\"",
            "summary_large_image",
            "https://isles.test/atoll/preview.png",
        ] {
            assert!(html.contains(text), "{} needs {text}", page.file());
        }
    }
    let mut descriptions = Vec::new();
    for page in [Page::Home, Page::Press, Page::Numbers] {
        let html = read(page.file())?;
        descriptions
            .extend(attributes(&html, "name=\"description\" content=\"").map(str::to_owned));
    }
    descriptions.sort();
    descriptions.dedup();
    assert_eq!(descriptions.len(), 3);
    // A host serves the error page at any depth, so every address is complete.
    let error = read("404.html")?;
    assert!(error.contains("href=\"/atoll/site.css?v="));
    assert!(error.contains("class=\"brand\" href=\"/atoll/index.html\""));
    assert!(attributes(&error, "href=\"").all(|href| {
        href.starts_with("/atoll/")
            || href == "#main"
            || href == "https://source.isles.test/code"
            || href == page::Page::Missing.canonical(&config)
    }));
    let privacy = read("privacy.html")?;
    assert!(privacy.contains("Harbour &#38; Bay") || privacy.contains("Harbour &amp; Bay"));
    assert!(!privacy.contains("Harbour & Bay"));
    for text in [
        "Privacy",
        "Datenschutz",
        "Test Crew",
        "Article 6(1)(f) GDPR",
        "Art. 6 Abs. 1 Buchst. f DSGVO",
        "object to its use",
        "widersprechen",
        "only to answer",
        "nur für die Antwort",
        "Join the test",
        "mailto:",
        "IP address",
        "IP-Adresse",
        "lang=\"de\"",
    ] {
        assert!(privacy.contains(text), "{text}");
    }
    let policies: Vec<_> = attributes(&privacy, "href=\"")
        .filter(|href| href.starts_with("https://harbour.test/privacy?a=1&"))
        .collect();
    assert_eq!(policies.len(), 2);
    let imprint = read("imprint.html")?;
    for text in ["Impressum", "Jetty Square", "Test Harbour", "Test Crew"] {
        assert!(imprint.contains(text));
    }
    let home = read("index.html")?;
    // Contact leads to the address, which also helps without a mail program.
    assert!(imprint.contains("<a id=\"email\" href=\"mailto:team@isles.test\">"));
    assert!(home.contains("<a href=\"imprint.html#email\">Contact</a>"));
    assert!(
        read("docs/quickstart.html")?.contains("<a href=\"../imprint.html#email\">Contact</a>")
    );
    assert!(!home.contains("mailto:"));
    assert!(home.contains("href=\"https://join.isles.test/invite\""));
    assert!(home.contains("Works today") && home.contains("Test distribution"));
    assert!(!home.contains("Jetty Square"));
    for label in ["Impressum", "Datenschutz"] {
        assert!(home.contains(&format!(" · <span lang=\"de\">{label}</span>")));
    }
    // The links are flex boxes, which drop the space after the dot.
    assert!(read("site.css")?.contains(".legal-links a{gap:"));
    let headers = read("_headers")?;
    for needle in [
        "default-src 'none'",
        "script-src 'none'",
        "style-src 'self'",
        "'sha256-",
        "frame-ancestors 'none'",
        "img-src 'self'",
        "font-src 'self'",
        "X-Content-Type-Options: nosniff",
        "Referrer-Policy: no-referrer",
        "max-age=604800",
        "max-age=300",
    ] {
        assert!(headers.contains(needle), "{needle}");
    }
    assert!(!headers.contains("unsafe-inline"));
    for (path, rule) in [
        ("", "300, no-transform"),
        ("press", "300, no-transform"),
        ("press.html", "300, no-transform"),
        ("fonts/*", "604800"),
        ("network.svg", "300"),
        ("studio-home.webp", "300"),
        ("preview.png", "300"),
    ] {
        assert!(headers.contains(&format!(
            "\n/atoll/{path}\n  Cache-Control: public, max-age={rule}\n"
        )));
    }
    Ok(())
}

/// The words of the still page and the controls that follow them share a place.
#[test]
fn nothing_on_the_home_page_moves_when_its_programs_arrive() -> Result<()> {
    let files = export::build(root(), None, Vec::new())?;
    let css = std::str::from_utf8(&files["site.css"])?;
    // A program may only show or hide what has its place already. The caption
    // below the belt is the exception. Both of its versions are one line.
    for rule in css
        .split('}')
        .filter(|rule| rule.contains("[data-world=on]"))
    {
        assert!(
            !rule.contains("display:") || rule.contains("caption"),
            "{rule}"
        );
    }
    assert!(!css.contains("[data-tools"));
    let waiting =
        "html:not([data-world=on]) .site .live,[data-world=on] .site .static{visibility:hidden}";
    assert!(css.contains(&format!("@media screen{{\n{waiting}")));
    // Without scripts or motion nothing is held free for controls.
    assert!(css.contains(
        "@media (prefers-reduced-motion:reduce),(scripting:none){.site .live{display:none}}"
    ));
    let quiet = css.split_once("@media (scripting:none){").unwrap().1;
    assert!(quiet.contains(".site .tool{display:none}"));

    let html = std::str::from_utf8(&files["index.html"])?;
    let pairs: Vec<_> = html.split("<div class=\"swap").skip(1).collect();
    assert_eq!(pairs.len(), 3);
    for pair in pairs {
        assert!(pair.contains("class=\"live") && pair.contains("class=\"static"));
    }
    let entries = html.split_once("id=\"status\"").unwrap().1;
    let entries: Vec<_> = entries
        .split("<li><span class=\"static\">")
        .skip(1)
        .map(|entry| entry.split_once("</li>").unwrap().0)
        .collect();
    assert_eq!(entries.len(), 9);
    for entry in entries {
        let (name, button) = entry.split_once("</span>").unwrap();
        assert!(button.ends_with(&format!(">{name}</button>")), "{entry}");
    }
    Ok(())
}

#[test]
fn every_picture_has_its_place_before_it_arrives() -> Result<()> {
    let files = export::build(root(), None, Vec::new())?;
    let css = std::str::from_utf8(&files["site.css"])?;
    assert!(css.contains(".site :is(.still,canvas){position:absolute;"));
    assert!(css.contains(".site .sea-still{position:absolute;"));
    for (name, bytes) in files.iter().filter(|(name, _)| name.ends_with(".html")) {
        for tag in std::str::from_utf8(bytes)?.split("<img ").skip(1) {
            let tag = tag.split_once('>').unwrap().0;
            assert!(
                tag.contains("width=\"") && tag.contains("height=\"")
                    || tag.contains("class=\"still\"")
                    || tag.contains("class=\"sea-still\""),
                "{name}: {tag}"
            );
        }
    }
    Ok(())
}

/// Where the home page and the docs are, seen from a page of the test site.
fn landmarks(name: &str) -> (&'static str, &'static str) {
    match name {
        "index.html" => ("", "docs/index.html"),
        "404.html" => ("/atoll/index.html", "/atoll/docs/index.html"),
        _ if name.starts_with("docs/") => ("../index.html", "index.html"),
        _ => ("index.html", "docs/index.html"),
    }
}

#[test]
fn every_page_has_the_same_bar() -> Result<()> {
    let tmp = tempdir()?;
    let config = configure(tmp.path(), COMPLETE)?;
    let files = export::build(root(), Some(&config), Vec::new())?;
    let mut bars = BTreeSet::new();
    let mut pages = 0;
    for (name, bytes) in files.iter().filter(|(name, _)| name.ends_with(".html")) {
        let html = std::str::from_utf8(bytes)?;
        let (front, docs) = landmarks(name);
        let (_, bar) = html.split_once("<header class=\"topbar\">").unwrap();
        let (bar, rest) = bar.split_once("</header>").unwrap();
        assert!(!rest.contains("class=\"topbar\"") && !html.contains("Back to Atoll"));
        for part in ["arena", "studio", "deep", "chart"] {
            assert!(bar.contains(&format!("href=\"{front}#{part}\"")), "{name}");
        }
        assert!(bar.contains(&format!("<a href=\"{docs}\"")), "{name}");
        assert_eq!(
            bar.contains("aria-current"),
            name.starts_with("docs/"),
            "{name}"
        );
        let top = if front.is_empty() { "#title" } else { front };
        bars.insert(
            bar.replace(&format!("href=\"{top}\""), "href=\"home\"")
                .replace(&format!("href=\"{docs}\""), "href=\"docs\"")
                .replace(&format!("href=\"{front}#"), "href=\"#")
                .replace(" aria-current=\"true\"", ""),
        );
        pages += 1;
    }
    assert!(pages > 40);
    assert_eq!(bars.len(), 1);
    // It has one width too, and the sheet of the docs does not change it.
    let docs = std::str::from_utf8(&files["docs/docs.css"])?;
    assert!(!docs.contains("topbar") && !docs.contains(".brand"));
    assert!(std::str::from_utf8(&files["site.css"])?.contains(".site .topbar .wide{inline-size:"));
    Ok(())
}

/// Both ends of a transition need the rule. All pages share the sheet with it.
#[test]
fn the_content_fades_from_page_to_page_and_the_bar_stays() -> Result<()> {
    let files = export::build(root(), None, Vec::new())?;
    for (name, bytes) in files.iter().filter(|(name, _)| name.ends_with(".html")) {
        assert!(
            std::str::from_utf8(bytes)?.contains("site.css?v="),
            "{name}"
        );
    }
    let css = std::str::from_utf8(&files["site.css"])?;
    let docs = std::str::from_utf8(&files["docs/docs.css"])?;
    // Browsers skip it for people who asked for less motion.
    assert!(css.contains(
        "@media (prefers-reduced-motion:no-preference){\n@view-transition{navigation:auto}"
    ));
    assert_eq!(css.matches("navigation:auto").count(), 1);
    assert!(!docs.contains("@view-transition"));
    assert_eq!(css.matches("view-transition-name:").count(), 1);
    assert!(css.contains(".topbar{view-transition-name:site-bar;"));
    assert!(css.contains(
        "::view-transition-group(site-bar),::view-transition-new(site-bar){animation:none}"
    ));
    assert!(!docs.contains("site-bar"));
    Ok(())
}

#[test]
fn the_optional_button_and_disabled_imprint_leave_no_stale_links_or_files() -> Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("output");
    let source = tmp.path().join("publish.toml");
    fs::write(&source, COMPLETE)?;
    export::publish(root(), &source, &target)?;
    fs::write(
        &source,
        r#"
address = "https://isles.test"
email = "team@isles.test"
imprint = false
[host]
name = "Test network"
privacy = "https://harbour.test/privacy"
[operator]
name = "Test Crew"
"#,
    )?;
    export::publish(root(), &source, &target)?;
    let dir = target.join("publish");
    assert!(!dir.join("imprint.html").exists());
    let headers = fs::read_to_string(dir.join("_headers"))?;
    assert!(headers.contains("\n/network.svg\n  Cache-Control: public, max-age=300\n"));
    assert!(!headers.contains("/atoll/"));
    let home = fs::read_to_string(dir.join("index.html"))?;
    assert!(!home.contains("imprint.html") && !home.contains("Join the test"));
    assert!(home.contains("<a href=\"mailto:team@isles.test\">Contact</a>"));
    assert!(home.contains("href=\"#chart\"") && home.contains("Works today"));
    let privacy = fs::read_to_string(dir.join("privacy.html"))?;
    assert!(!privacy.contains("another service") && !privacy.contains("Jetty Square"));
    assert!(privacy.contains("Test Crew is responsible for this site."));
    assert!(privacy.contains("Verantwortlich für diese Website ist Test Crew."));
    let (notice, _) = privacy.split_once("</main>").unwrap();
    assert_eq!(notice.matches("mailto:team@isles.test").count(), 2);
    let mut zip = zip::ZipArchive::new(fs::File::open(target.join("atoll-site.zip"))?)?;
    assert!(zip.by_name("imprint.html").is_err());
    Ok(())
}

#[test]
fn a_button_within_the_site_does_not_claim_to_open_another_service() -> Result<()> {
    let tmp = tempdir()?;
    let mut config = configure(tmp.path(), COMPLETE)?;
    let join = config.join.as_mut().unwrap();
    join.link = "https://isles.test/atoll/?from=button&lang=en#status".into();
    let files = export::build(root(), Some(&config), Vec::new())?;
    let privacy = std::str::from_utf8(&files["privacy.html"])?;
    assert!(!privacy.contains("another service") && !privacy.contains("anderen Dienst"));
    config.join.as_mut().unwrap().link.push_str("-missing");
    config.repository = Some(format!("{}/missing.html", config.address));
    let error = export::build(root(), Some(&config), Vec::new()).unwrap_err();
    let report = error.to_string();
    assert!(report.contains("join.link has a broken link within the site"));
    assert_eq!(report.matches("repository has a broken link").count(), 1);
    Ok(())
}

#[test]
fn invalid_inputs_report_every_problem_without_writing_or_replacing_anything() -> Result<()> {
    let tmp = tempdir()?;
    let output = tmp.path().join("output");
    let source = tmp.path().join("publish.toml");
    fs::write(&source, "address = 'http://unfinished.test/'")?;
    let error = export::publish(tmp.path(), &source, &output)
        .unwrap_err()
        .to_string();
    for field in [
        "address",
        "email",
        "host.privacy",
        "operator.name",
        "host.name",
        "imprint",
        "studio-map.webp",
        "preview.png",
    ] {
        assert!(error.contains(field), "{field}");
    }
    assert!(!output.exists());
    fs::create_dir_all(output.join("publish"))?;
    let old = output.join("publish/index.html");
    let archive = output.join("atoll-site.zip");
    fs::write(&old, "old page")?;
    fs::write(&archive, "old zip")?;
    for input in ["[imprint", include_str!("../publish.example.toml")] {
        fs::write(&source, input)?;
        assert!(export::publish(root(), &source, &output).is_err());
        assert_eq!(fs::read_to_string(&old)?, "old page");
        assert_eq!(fs::read_to_string(&archive)?, "old zip");
    }
    Ok(())
}

#[test]
fn the_rendered_site_is_audited_before_it_can_be_installed() -> Result<()> {
    let tmp = tempdir()?;
    let config = configure(tmp.path(), COMPLETE)?;
    let mut files = export::build(root(), Some(&config), Vec::new())?;
    let html = files.get_mut("index.html").unwrap();
    html.extend_from_slice(
        br##"
<meta name="robots" content="noindex">
<a href="#absent">broken section</a>
<a href="absent.html">broken page</a>
<a href="press.html#absent">broken cross-page fragment</a>
<a href="https://isles.test/atoll/#absent">broken absolute link</a>
<a href="http://isles.test">unsecured</a>
<div style="color:red">TODO</div>
"##,
    );
    html.extend_from_slice(format!("{}/{}", env!("CARGO_MANIFEST_DIR"), "local-test").as_bytes());
    let imprint = String::from_utf8(files["imprint.html"].clone())?;
    files.insert(
        "imprint.html".into(),
        imprint.replace("noindex", "all").into_bytes(),
    );
    let mut issues = Vec::new();
    audit::inspect(&files, Some(&config), &mut issues);
    let all = issues.join("\n");
    for problem in [
        "index.html still contains noindex",
        "imprint.html needs noindex",
        "TODO",
        "local path",
        "#absent",
        "absent.html",
        "press.html#absent",
        "https",
        "stylesheet",
        "within the site",
    ] {
        assert!(all.contains(problem), "{problem}: {all}");
    }
    Ok(())
}

#[test]
fn sections_share_the_same_vertical_insets_on_every_screen() {
    let screen = crate::style::CSS.split("@media print").next().unwrap();
    let screen = format!("{screen}\n{}", crate::docs::EVENING_CSS);
    let mut insets = Vec::new();
    for rule in screen.split('}') {
        let Some((selector, declarations)) = rule.rsplit_once('{') else {
            continue;
        };
        let selector = selector.trim();
        if declarations.contains("--section-space:") {
            assert!(selector.ends_with(".site"), "{selector}");
        }
        let section = selector.ends_with(".ui-section")
            || selector.ends_with(":is(.ui-section,.wrap)")
            || [
                "raise",
                "arena",
                "workshop",
                "studio",
                "map",
                "tern",
                "deep",
                "chart",
                "build",
                "docs",
                "questions",
            ]
            .iter()
            .any(|id| selector.ends_with(&format!("#{id}")));
        if section {
            insets.extend(
                declarations
                    .split(';')
                    .map(str::trim)
                    .filter(|s| s.starts_with("padding")),
            );
        }
    }
    assert_eq!(insets, ["padding-block:var(--section-space)"]);
}

#[test]
fn budget_counts_the_largest_crop_once_and_skips_lazy_alternatives() {
    let html = br#"<picture><source srcset="a"><source srcset="b"><source srcset="c"><img src="d"></picture>
        <picture><source srcset="e"><img src="f" loading="lazy"></picture><img src="g">"#;
    let mut files = export::Files::from([("index.html".into(), html.to_vec())]);
    for (name, bytes) in [
        ("a", 9),
        ("b", 18),
        ("c", 2),
        ("d", 3),
        ("e", 27),
        ("f", 4),
        ("g", 5),
    ] {
        files.insert(name.into(), vec![0; bytes]);
    }
    assert_eq!(audit::weight(&files, false), html.len() + 18 + 5);
    assert_eq!(audit::weight(&files, true), html.len() + 18 + 27 + 5);
}

#[test]
fn first_view_cost_comes_from_the_files_the_page_requests() -> Result<()> {
    let tmp = tempdir()?;
    let config = configure(tmp.path(), COMPLETE)?;
    let mut files = export::build(root(), Some(&config), Vec::new())?;
    let css = files["site.css"].len();
    let weight = audit::weight(&files, false);
    let html = std::str::from_utf8(&files["index.html"])?;
    let lazy: usize = attributes(html, "src=\"")
        .filter(|name| *name != "voyage/title-hero.png")
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|name| files[name].len())
        .sum();
    assert_eq!(audit::weight(&files, true), weight + lazy);
    // Without scripts browsers may fetch every image, ignoring loading=lazy.
    // The local body face saves a network request on this path only.
    let stylesheet = std::str::from_utf8(&files["site.css"])?;
    assert!(stylesheet.contains("@media (scripting:none)"));
    // No font arrives late and moves the text that is already there.
    assert!(!stylesheet.contains("font-display: swap"));
    assert_eq!(stylesheet.matches("font-display: optional").count(), 1);
    assert!(stylesheet.contains("--font-body:\"Local Noto Sans\",system-ui,sans-serif"));
    let stills = weight + lazy - files["fonts/notosans/notosans.woff2"].len();
    assert!(stills <= 400_000, "{stills} script-free bytes");
    for essential in [
        "index.html",
        "site.css",
        "voyage/title-hero.png",
        page::PIXEL_FONTS[0],
        page::PIXEL_FONTS[1],
        page::TEXT_FONT,
    ] {
        assert!(weight >= files[essential].len());
    }
    assert!(
        css <= 60_000 && weight <= 400_000,
        "{css} CSS bytes, {weight} initial bytes"
    );
    files.get_mut("site.css").unwrap().resize(650_000, b' ');
    let mut issues = Vec::new();
    audit::inspect(&files, Some(&config), &mut issues);
    assert!(issues.iter().any(|issue| issue.contains("400 KB")));
    assert!(issues.iter().any(|issue| issue.contains("60 KB")));
    Ok(())
}

#[test]
fn an_archive_install_error_preserves_the_previous_directory() -> Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("output");
    let source = tmp.path().join("publish.toml");
    fs::write(&source, COMPLETE)?;
    fs::create_dir_all(target.join("publish"))?;
    let last = target.join("publish/index.html");
    fs::write(&last, "previous build")?;
    // A directory cannot be replaced with a ZIP file. Fail after staging both.
    fs::create_dir(target.join("atoll-site.zip"))?;
    assert!(export::publish(root(), &source, &target).is_err());
    assert_eq!(fs::read_to_string(last)?, "previous build");
    assert!(!target.join("publish/imprint.html").exists());
    Ok(())
}
