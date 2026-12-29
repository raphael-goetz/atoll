//! Copy and illustrations for people writing about Atoll.

use atoll_ui::{AtollWordmark, Glyph, Icon, IslandMark};
use dioxus::prelude::*;

use crate::{art::PICTURES, assets::SHOTS, config::Publish, facts::*, page::Brand};

const SHORT: &str = "Atoll is a free game maker and server platform for Minecraft Java Edition. One program runs a lobby, game servers, a proxy and a web app. Creators can make games from templates, test them with bots and give players custom items, mobs and sounds without asking them to install mods.";
const LONG: [&str; 4] = [
    "Atoll is a free game maker and server platform for Minecraft Java Edition. One program for Linux and macOS runs the lobby, game servers, a proxy and Studio, the web app.",
    "Start with a template and set the rules. Even a change to a kit needs a new bot test before the game can go live. Game makers can write new rules in Rust. Atoll turns custom items, mobs and sounds into a resource pack players can accept without installing a mod.",
    "When an arena fills up, Atoll can start another. Players can ask staff for help in the game and take the conversation with them when they switch servers. Teams can read reports in Studio and issue bans.",
    "Atoll builds on Pumpkin, an open-source Minecraft server written in Rust. Survival is missing the Nether and the End. The project is in pre-alpha. No community has run on it yet.",
];

pub(crate) const LOGOS: [(&str, &str, &str); 2] = [
    ("atoll-white.svg", "White logo", "#FAFAFA"),
    ("atoll-black.svg", "Black logo", "#0A0A0A"),
];

/// Reuse the two Studio vectors at their native proportions. No text outlines
/// or embedded typefaces are needed for the wordmark.
pub(crate) fn logo(ink: &str) -> String {
    let pair = dioxus::ssr::render_element(rsx! {
        IslandMark { size: 32 }
        g { transform: "translate(44 4)", AtollWordmark { size: 24, decorative: true } }
    });
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="152" height="32" viewBox="0 0 152 32" color="{ink}" role="img"><title>Atoll</title>{pair}</svg>"#
    )
}

pub(crate) fn press(publish: Option<&Publish>) -> Element {
    let memory = memory_gib();
    let contact = publish.map(|config| config.email.clone());
    let has_repository = publish.is_some_and(|config| config.repository.is_some());
    let short_words = SHORT.split_whitespace().count();
    let long_words = LONG.join(" ").split_whitespace().count();
    rsx! {
        a { class: "ui-skip", href: "#main", "Skip to content" }
        header { class: "mast wide",
            Brand { home: "index.html" }
            a { href: "index.html", Icon { glyph: Glyph::ArrowLeft } "Back to Atoll" }
        }
        main { class: "wrap press", id: "main", tabindex: "-1",
            h1 { "Atoll press kit" }
            p { class: "one-line", "Atoll is a free game maker and server platform for Minecraft Java Edition." }
            section {
                h2 { "Short description" }
                div {
                    h3 { "{short_words} words" }
                    p { "{SHORT}" }
                }
            }
            section {
                h2 { "Long description" }
                div {
                    h3 { "{long_words} words" }
                    for paragraph in LONG {
                        p { "{paragraph}" }
                    }
                }
            }
            section {
                h2 { "Facts" }
                dl {
                    dt { "Stage" }
                    dd {
                        "Pre-alpha. No community has run on Atoll yet."
                        if !has_repository {
                            " You can’t download Atoll yet."
                        }
                    }
                    dt { "Player client" }
                    dd { "Minecraft Java Edition {JAVA}" }
                    dt { "Server platforms" }
                    dd { "Linux and macOS" }
                    dt { "Cost" }
                    dd { "Atoll is free. Operators pay for the machine, traffic and electricity." }
                    dt { "Desktop test" }
                    dd {
                        "With {PLAYERS} bots, a lobby, {ARENAS} and a survival server used {CPU_THREADS} CPU threads and {memory} GiB over {LOAD_TIME}. "
                        a { href: "index.html#load", "See the network test" }
                    }
                    if let Some(mail) = contact {
                        dt { "Contact" }
                        dd { a { href: "mailto:{mail}", "{mail}" } }
                    }
                }
            }
            section {
                h2 { "Logos" }
                div {
                    p { "You may use the logo and these pictures in reports about Atoll." }
                    div { class: "logos",
                        for (file, label, _) in LOGOS {
                            a { href: file, download: file,
                                img { src: file, alt: "Atoll", width: "152", height: "32" }
                                span { Icon { glyph: Glyph::Download } "{label} · SVG" }
                            }
                        }
                    }
                }
            }
            section {
                h2 { "Screenshots" }
                div { class: "artwork screens",
                    for (file, alt) in SHOTS {
                        a { key: "{file}", href: file, download: file,
                            img { src: file, alt, width: "1440", height: "900", loading: "lazy" }
                            span { Icon { glyph: Glyph::Download } "{file}" }
                        }
                    }
                }
            }
            section {
                h2 { "Illustrations" }
                div { class: "artwork",
                    for picture in PICTURES {
                        a { href: picture.file(), download: picture.file(),
                            img { src: picture.file(), alt: picture.alt(), loading: "lazy" }
                            span { Icon { glyph: Glyph::Download } "{picture.file()}" }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.site .mast > a:not(.stage,.brand) { margin-inline-start:auto; gap:8px }
.site .press .one-line { max-width:32ch; margin-block:1.75rem 4rem; font-size:clamp(1.375rem,2.4vw,2rem); line-height:1.4 }
.site .press section { display:grid; grid-template-columns:1fr 2fr; gap:2rem; border-top:1px solid var(--border); padding-block:clamp(2rem,4vw,4rem) }
.site .press h2 { margin:0; font-size:clamp(2.5rem,4vw,4rem); text-wrap:initial }
.site .press :is(h3,dt) { font:var(--type-label); letter-spacing:var(--tracking-label); color:var(--muted); margin-block:0 .5rem }
.site .press dd { margin-bottom:1.5rem; font-size:var(--copy); max-width:52ch }
.site .press .logos,.site .press .artwork { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:2rem }
.site .press :is(.logos,.artwork) a { display:grid; gap:.75rem; align-items:end }
.site .press :is(.logos,.artwork) span { display:flex; gap:8px; align-items:center; min-height:2.75rem }
.site .press p+.logos { margin-top:1.5rem }
.site .press .logos img { box-sizing:content-box; padding:2rem max(0px,50% - 76px); width:min(152px,100%); background:#0A0A0A }
.site .press .logos a+a img { background:#FAFAFA }
.site .press .artwork img { max-height:16rem; object-fit:contain }
.site .press .artwork a:first-child { grid-column:1/-1 }
.site .press .artwork a:first-child img { max-height:none }
@media print {
  .site .press .logos img { print-color-adjust:exact }
  .site .press :is(.logos,.artwork) a { break-inside:avoid }
}
@media (width < 48rem) {
  .site .press section,.site .press .logos,.site .press .artwork { grid-template-columns:minmax(0,1fr) }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_descriptions_match_the_requested_word_counts() {
        assert_eq!(SHORT.split_whitespace().count(), 50);
        assert_eq!(LONG.join(" ").split_whitespace().count(), 150);
    }
}
