//! The document frame is escaped here. Dioxus renders the entire visible page.

use anyhow::{Result, bail};
use atoll_ui::{AtollWordmark, Footer, FooterColumn, Glyph, Icon, IslandMark, SectionLink};
use dioxus::prelude::*;

use crate::{
    config::Publish,
    facts::{ATOLL_MS, PAPER_MS},
    home, notices, numbers, press,
};

pub(crate) const REPOSITORY: &str = "https://github.com/raphael-goetz/atoll";
pub(crate) const INTRO: &str = "Host your community’s lobby and games on one computer. Manage them in Studio, Atoll’s web app.";

pub(crate) fn repository(publish: Option<&Publish>) -> &str {
    publish
        .and_then(|config| config.repository.as_deref())
        .unwrap_or(REPOSITORY)
}
pub(crate) const LEGAL: &str =
    "Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.";
/// The pixel fonts for headlines and labels.
pub(crate) const PIXEL_FONTS: [&str; 2] =
    ["fonts/jersey10/jersey10.woff2", "fonts/tiny5/tiny5.woff2"];
pub(crate) const TEXT_FONT: &str = "fonts/notosans/notosans.woff2";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Home,
    Press,
    Numbers,
    Imprint,
    Privacy,
    Missing,
    Licenses,
}

impl Page {
    pub(crate) fn file(self) -> &'static str {
        match self {
            Self::Home => "index.html",
            Self::Press => "press.html",
            Self::Numbers => "numbers.html",
            Self::Imprint => "imprint.html",
            Self::Privacy => "privacy.html",
            Self::Missing => "404.html",
            Self::Licenses => "licenses.html",
        }
    }

    /// Pages with the owner's name or address. An address in a search index or
    /// an archive cannot be called back.
    pub(crate) fn personal(self) -> bool {
        matches!(self, Self::Imprint | Self::Privacy)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Home => "Atoll · Make Minecraft networks affordable again",
            Self::Press => "Atoll press kit",
            Self::Numbers => "Atoll · How we measured",
            Self::Imprint => "Atoll · Imprint · Impressum",
            Self::Privacy => "Atoll · Privacy · Datenschutz",
            Self::Missing => "Atoll · Page not found",
            Self::Licenses => "Atoll · Licenses",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Press => {
                "Descriptions, facts, logos and pictures for people who write about Atoll."
            }
            Self::Numbers => {
                "How we tested Atoll with bots, how it compared with Paper and Velocity in one round, and what the tests leave out."
            }
            Self::Missing => "This page could not be found. Return to the Atoll home page.",
            Self::Licenses => {
                "Licenses for Atoll, its public libraries and the fonts on this site."
            }
            Self::Imprint => "Who runs this site and how to get in touch.",
            Self::Privacy => {
                "How this site handles your information and how to reach its operator."
            }
            Self::Home => INTRO,
        }
    }

    pub(crate) fn canonical(self, config: &Publish) -> String {
        canonical(self.file(), config)
    }
}

pub(crate) fn render(
    page: Page,
    publish: Option<&Publish>,
    inline: Option<&str>,
) -> Result<String> {
    let single = inline.is_some();
    // A host can serve the error page at any depth, including on project sites.
    let prefix = match (page, publish) {
        (Page::Missing, Some(config)) => config.site_path()?,
        _ => String::new(),
    };
    let content = match page {
        Page::Home => home::home(publish, single),
        _ => {
            let main = match (page, publish) {
                (Page::Press, _) => press::press(publish),
                (Page::Licenses, _) => notices::licenses(repository(publish)),
                (Page::Missing, _) => rsx! {
                    main { class: "wrap notice", id: "main", tabindex: "-1",
                        h1 { "Page not found" }
                        p { "We couldn’t find this page." }
                    }
                },
                (Page::Numbers, _) => numbers::numbers(),
                (Page::Privacy, Some(config)) => notices::privacy(config),
                (
                    Page::Imprint,
                    Some(Publish {
                        imprint: Some(address),
                        operator,
                        email,
                        ..
                    }),
                ) => notices::imprint(operator, address, email),
                _ => bail!("{} needs publication details.", page.file()),
            };
            let scene = match page {
                Page::Numbers => "deep",
                Page::Privacy | Page::Imprint => "tern",
                Page::Missing => "map",
                Page::Licenses => "dawn",
                _ => "title",
            };
            rsx! {
                a { class: "ui-skip", href: "#main", "Skip to content" }
                header { class: "mast",
                    img { src: "{prefix}voyage/{scene}-hero.png", alt: "", aria_hidden: "true" }
                    div { class: "wide",
                        Brand { home: "{prefix}index.html" }
                        a { class: "ui-btn", "data-variant": "primary", href: "{prefix}index.html", Icon { glyph: Glyph::ArrowLeft } "Back to Atoll" }
                    }
                }
                {main}
            }
        }
    };
    Ok(document(
        Document {
            file: page.file(),
            title: page.title(),
            description: page.description(),
            prefix: &prefix,
        },
        content,
        publish,
        inline,
    ))
}

pub(crate) struct Document<'a> {
    pub file: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub prefix: &'a str,
}

pub(crate) fn document(
    head: Document<'_>,
    content: Element,
    publish: Option<&Publish>,
    inline: Option<&str>,
) -> String {
    let home = head.file == Page::Home.file();
    let compact = inline.is_some() || head.file == Page::Missing.file();
    let body = dioxus::ssr::render_element(rsx! {
        {content}
        {footer(publish, compact, home, head.prefix)}
    });
    // Keep constant component styles in the sheet for a strict style-src.
    let mut body = body
        .replace(" style=\"--reveal-step:50ms;\"", "")
        .replace(" style=\"--slider-low:0;--slider-high:0;\"", "")
        .replace(" style=\"aspect-ratio:1440 / 476;\"", "")
        .replace(" aria-checked=\"true\"", "");
    // These are server-rendered Studio controls. Connect their unique input
    // IDs to the small browser program without shipping Dioxus hydration.
    if home {
        let label = atoll_voyage::scenes::map::cut_label(0);
        let cut = format!(r#"data-say="map:cut" aria-valuetext="{label}""#);
        let reading = r#"class="ui-slider-reading" aria-hidden="true">"#;
        body = body.replacen(&format!("{reading}0<"), &format!("{reading}{label}<"), 1);
        for (id, binding) in [
            ("target", "data-say=\"arena:target\""),
            ("rounds", "data-say=\"arena:rounds\""),
            ("runs", "data-say=\"arena:runs\""),
            ("cut", cut.as_str()),
            ("player-search", "data-search=\"\""),
        ] {
            let input = format!(" id=\"{id}\"");
            body = body.replacen(&input, &format!("{input} {binding}"), 1);
        }
    }
    let heading = escape(head.title);
    let description = escape(head.description);
    let links = metadata(head.file, publish);
    let prefix = escape(head.prefix);
    let style = match inline {
        Some(css) => format!("<style>{css}</style>"),
        None if head.file.starts_with("docs/") => r#"<link rel="stylesheet" href="../site.css">
<link rel="stylesheet" href="docs.css">"#
            .to_owned(),
        None => format!(r#"<link rel="stylesheet" href="{prefix}site.css">"#),
    };
    let fonts = if inline.is_some() {
        String::new()
    } else {
        preloads(&prefix)
    };
    format!(
        r#"<!doctype html>
<html lang="en" data-theme="dark"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark">
<meta name="theme-color" content="black">
<title>{heading}</title>
<meta name="description" content="{description}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="Atoll">
<meta property="og:title" content="{heading}">
<meta property="og:description" content="{description}">
{links}
<link rel="icon" href="{prefix}favicon-16.png" type="image/png" sizes="16x16">
<link rel="icon" href="{prefix}icon-512.png" type="image/png" sizes="512x512">
<link rel="icon" href="{prefix}favicon.png" type="image/png" sizes="32x32">
<link rel="icon" href="{prefix}icon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="{prefix}apple-touch-icon.png" sizes="180x180">
{fonts}{style}
</head><body class="ui site">{body}</body></html>
"#
    )
}

/// Ask for the fonts together with the style sheet, so that the first text is
/// painted in them. Pages without scripts do not use the large text font.
fn preloads(prefix: &str) -> String {
    let [headline, label] = PIXEL_FONTS;
    [
        (headline, ""),
        (label, ""),
        (TEXT_FONT, r#" media="(scripting:enabled)""#),
    ]
    .map(|(font, when)| {
        format!(
            r#"<link rel="preload" href="{prefix}{font}" as="font" type="font/woff2"{when} crossorigin>
"#
        )
    })
    .concat()
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn metadata(file: &str, publish: Option<&Publish>) -> String {
    let Some(config) = publish else {
        return r#"<meta name="robots" content="noindex">"#.to_owned();
    };
    let canonical = escape(&canonical(file, config));
    let image = escape(&format!("{}/preview.png", config.address));
    let alt = "Atoll. Make Minecraft networks affordable again.";
    let robots = if [Page::Imprint.file(), Page::Privacy.file()].contains(&file) {
        "<meta name=\"robots\" content=\"noindex\">\n"
    } else {
        ""
    };
    format!(
        r#"{robots}<link rel="canonical" href="{canonical}">
<meta property="og:url" content="{canonical}">
<meta property="og:image" content="{image}">
<meta property="og:image:type" content="image/png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="{alt}">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:image" content="{image}">
<meta name="twitter:image:alt" content="{alt}">"#
    )
}

pub(crate) fn canonical(file: &str, config: &Publish) -> String {
    let path = if file == Page::Home.file() { "" } else { file };
    format!("{}/{path}", config.address)
}

fn footer(publish: Option<&Publish>, compact: bool, home: bool, prefix: &str) -> Element {
    let mut columns = Vec::new();
    if !compact {
        let local = |label: &str, id: &str| {
            let path = if home { "" } else { "index.html" };
            SectionLink::new(label, format!("{prefix}{path}#{id}"))
        };
        let mut project = vec![
            SectionLink::new("Repository", repository(publish)),
            SectionLink::new("Press kit", format!("{prefix}press.html")),
            SectionLink::new("Licenses", format!("{prefix}licenses.html")),
        ];
        if let Some(config) = publish {
            project.push(SectionLink::new(
                "Contact",
                format!("mailto:{}", config.email),
            ));
        }
        columns = vec![
            FooterColumn {
                heading: "Atoll".into(),
                links: vec![
                    local("Games", "arena"),
                    local("Studio", "studio"),
                    local("Status", "chart"),
                ],
            },
            FooterColumn {
                heading: "Docs".into(),
                links: vec![
                    SectionLink::new("Read the docs", format!("{prefix}docs/index.html")),
                    local("Build Atoll", "build"),
                    local("Questions", "questions"),
                    SectionLink::new("How we measured", format!("{prefix}numbers.html")),
                ],
            },
            FooterColumn {
                heading: "Project".into(),
                links: project,
            },
        ];
    }
    let brand = rsx! {
        Brand { guide: prefix == "../" }
        p { "{INTRO}" }
        if publish.is_none() {
            p { "Preview. Not published." }
        } else if let Some(line) = publish.and_then(|config| config.licence.as_ref()) {
            p { "{line}" }
        }
        if let Some(config) = publish.filter(|_| !compact) {
            div { class: "legal-links",
                if config.imprint.is_some() {
                    a { href: "{prefix}imprint.html", "Imprint · " span { lang: "de", "Impressum" } }
                }
                a { href: "{prefix}privacy.html", "Privacy · " span { lang: "de", "Datenschutz" } }
            }
        }
    };
    rsx! {
        div { class: "shore",
            if home || prefix == "../" {
                img { class: "sea-still", src: "{prefix}voyage/arena-hero.png", alt: "", aria_hidden: "true", loading: "lazy" }
            }
            Footer { brand, columns, legal: LEGAL }
        }
    }
}

/// The mark and the name. Pages other than the front page pass its address.
#[component]
pub(crate) fn Brand(home: Option<String>, #[props(default)] guide: bool) -> Element {
    // Let the browser cache the same two marks across every guide chapter.
    let artwork = if guide {
        rsx! { img { src: "../atoll-white.svg", width: "152", height: "32", alt: "Atoll" } }
    } else {
        rsx! {
            IslandMark { size: 32 }
            AtollWordmark { size: 24, decorative: home.is_some() }
        }
    };
    match home {
        Some(href) => rsx! {
            a { class: "brand", href, aria_label: "Atoll home",
                {artwork}
            }
        },
        None => rsx! {
            span { class: "brand", {artwork} }
        },
    }
}

#[component]
pub(crate) fn Headline() -> Element {
    rsx! {
        h1 { id: "title-heading",
            span { "Make Minecraft" } " "
            span { "networks" } " "
            span { class: "promise", "affordable again" }
        }
    }
}

/// Render the scene selectors and the measured bars into the external stylesheet.
/// No inline styles are needed, even for an installation below a project path.
pub(crate) fn positions() -> String {
    let mut css = String::new();
    for (name, _, _, _) in home::STAGE {
        // Radios swap pictures in calm mode and in the standalone handout.
        css.push_str(&format!(
            ".stage:has(input[value={name}]:checked) [data-picture={name}],\n\
             html:not([data-world=on]) .stage:has(input[value={name}]:checked) [data-caption={name}],\n\
             [data-world=on] [data-now={name}] [data-caption={name}] {{display:block}}\n"
        ));
    }
    for (name, value) in [("atoll", ATOLL_MS), ("paper", PAPER_MS)] {
        let width = value / ATOLL_MS.max(PAPER_MS) * 100.0;
        css.push_str(&format!(".meter.{name} span {{width:{width:.3}%}}\n"));
    }
    css
}
