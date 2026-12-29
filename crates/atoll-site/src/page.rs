//! The document frame is escaped here. Dioxus renders the entire visible page.

use anyhow::{Result, bail};
use atoll_ui::{AtollWordmark, Glyph, Icon, IslandMark};
use dioxus::prelude::*;

use crate::{
    art::{Picture, STOPS},
    config::Publish,
    facts::{ATOLL_MS, PAPER_MS},
    home, notices, numbers, press,
};

pub(crate) const INTRO: &str = "Atoll is a free game maker and server platform for Minecraft Java Edition, all in one program.";
pub(crate) const LEGAL: &str =
    "Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.";
pub(crate) const HEADLINE_FONT: &str = "fonts/jersey10/jersey10.woff2";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Home,
    Preview,
    Press,
    Numbers,
    Imprint,
    Privacy,
    Missing,
}

impl Page {
    pub(crate) fn file(self) -> &'static str {
        match self {
            Self::Home => "index.html",
            Self::Preview => "preview.html",
            Self::Press => "press.html",
            Self::Numbers => "numbers.html",
            Self::Imprint => "imprint.html",
            Self::Privacy => "privacy.html",
            Self::Missing => "404.html",
        }
    }

    /// Pages with the owner's name or address. An address in a search index or
    /// an archive cannot be called back.
    pub(crate) fn personal(self) -> bool {
        matches!(self, Self::Imprint | Self::Privacy)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Home | Self::Preview => "Atoll · Make Minecraft networks affordable again",
            Self::Press => "Atoll press kit",
            Self::Numbers => "Atoll · How we measured",
            Self::Imprint => "Atoll · Imprint · Impressum",
            Self::Privacy => "Atoll · Privacy · Datenschutz",
            Self::Missing => "Atoll · Page not found",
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
            _ => INTRO,
        }
    }

    pub(crate) fn canonical(self, config: &Publish) -> String {
        if self == Self::Home {
            format!("{}/", config.address)
        } else {
            format!("{}/{}", config.address, self.file())
        }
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
    let content = match (page, publish) {
        (Page::Preview, _) => rsx! {
            main { class: "preview",
                div { Brand {} Headline {} p { "{INTRO}" } }
                Sea {}
            }
        },
        (Page::Press, _) => press::press(publish),
        (Page::Home, _) => home::home(publish, single),
        (Page::Missing, _) => rsx! {
            header { class: "mast wide", Brand { home: "{prefix}index.html" } }
            main { class: "wrap notice", id: "main",
                h1 { "Page not found" }
                p { "We couldn’t find this page." }
                p { class: "back",
                    a { href: "{prefix}index.html", Icon { glyph: Glyph::ArrowLeft } "Back to Atoll" }
                }
            }
        },
        _ => {
            let main = match (page, publish) {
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
            rsx! {
                a { class: "ui-skip", href: "#main", "Skip to content" }
                header { class: "mast wide",
                    Brand { home: "index.html" }
                    a { href: "index.html", Icon { glyph: Glyph::ArrowLeft } "Back to Atoll" }
                }
                {main}
            }
        }
    };
    let body = dioxus::ssr::render_element(rsx! {
        {content}
        if page != Page::Preview {
            {footer(publish, single || page == Page::Missing)}
        }
    });
    let theme = if page == Page::Preview {
        "dark"
    } else {
        "system"
    };
    let heading = escape(page.title());
    let description = escape(page.description());
    let links = metadata(page, publish);
    let prefix = escape(&prefix);
    let style = match inline {
        Some(css) => format!("<style>{css}</style>"),
        None => format!(r#"<link rel="stylesheet" href="{prefix}site.css">"#),
    };
    Ok(format!(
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
<link rel="icon" href="{prefix}favicon.png" type="image/png" sizes="32x32">
<link rel="icon" href="{prefix}icon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="{prefix}apple-touch-icon.png" sizes="180x180">
<link rel="preload" href="{prefix}{HEADLINE_FONT}" as="font" type="font/woff2" crossorigin>
{style}
</head><body class="ui site">{body}</body></html>
"#
    ))
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn metadata(page: Page, publish: Option<&Publish>) -> String {
    let Some(config) = publish else {
        return r#"<meta name="robots" content="noindex">"#.to_owned();
    };
    let canonical = escape(&page.canonical(config));
    let image = escape(&format!("{}/preview.png", config.address));
    let alt = escape(Picture::Map.alt());
    let robots = if page.personal() {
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

fn footer(publish: Option<&Publish>, compact: bool) -> Element {
    rsx! {
        footer { class: "ui-footer",
            div { class: "wrap",
                div { class: "foot-links",
                    Brand {}
                    if !compact {
                        a { href: "numbers.html", "How we measured" }
                        a { href: "press.html", "Press kit" }
                        if let Some(config) = publish {
                            if let Some(repo) = &config.repository {
                                a { href: "{repo}", "Repository" }
                            }
                            a { href: "mailto:{config.email}", "Contact" }
                            if config.imprint.is_some() {
                                a { href: "imprint.html",
                                    span { "Imprint · " span { lang: "de", "Impressum" } }
                                }
                            }
                            a { href: "privacy.html",
                                span { "Privacy · " span { lang: "de", "Datenschutz" } }
                            }
                        }
                    }
                }
                if publish.is_none() {
                    p { class: "note", "Preview. Not published." }
                } else if let Some(line) = publish.and_then(|config| config.licence.as_ref()) {
                    p { class: "note", "{line}" }
                }
                p { class: "ui-footer-legal", "{LEGAL}" }
            }
        }
    }
}

/// The mark and the name. Pages other than the front page pass its address.
#[component]
pub(crate) fn Brand(home: Option<String>) -> Element {
    match home {
        Some(href) => rsx! {
            a { class: "brand", href, aria_label: "Atoll home",
                IslandMark { size: 32 }
                AtollWordmark { size: 24, decorative: true }
            }
        },
        None => rsx! {
            span { class: "brand",
                IslandMark { size: 32 }
                AtollWordmark { size: 24 }
            }
        },
    }
}

#[component]
pub(crate) fn Headline() -> Element {
    rsx! {
        h1 {
            "Make Minecraft "
            span { "networks " }
            span { class: "promise", "affordable again" }
        }
    }
}

#[component]
pub(crate) fn Sea() -> Element {
    rsx! {
        figure { class: "sea",
            img { src: Picture::Map.file(), alt: Picture::Map.alt(), width: "320", height: "224" }
            figcaption {
                for (i, (_, label, _, _)) in STOPS.into_iter().enumerate() {
                    span { key: "{label}", class: "stop-{i}", "{label}" }
                }
            }
        }
    }
}

/// Keep label positions and the common bar scale tied to their source data.
/// Published documents need no inline styles.
pub(crate) fn positions() -> String {
    let mut css = String::new();
    for (i, (_, _, x, y)) in STOPS.into_iter().enumerate() {
        let left = f64::from(x) / 3.2;
        let top = f64::from(y) / 2.24;
        css.push_str(&format!(
            ".sea .stop-{i} {{left:{left:.4}%;top:{top:.4}%}}\n"
        ));
    }
    for (name, value) in [("atoll", ATOLL_MS), ("paper", PAPER_MS)] {
        let width = value / ATOLL_MS.max(PAPER_MS) * 100.0;
        css.push_str(&format!(".meter.{name} span {{width:{width:.3}%}}\n"));
    }
    css
}
