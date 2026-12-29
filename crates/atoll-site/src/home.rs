//! The nine stops are real documents in miniature. The optional canvas replaces
//! only the backgrounds. Headings, links and the conversation work offline.

mod controls;
mod landing;
mod studio;

use atoll_ui::{Button, ButtonVariant, ControlSize, Glyph, Icon};
use dioxus::prelude::*;

use crate::{
    config::Publish,
    facts::{JAVA, READY},
    page::{Brand, Headline, INTRO, repository},
};

pub(crate) const PUMPKIN: &str = "https://github.com/Pumpkin-MC/Pumpkin";

// Name, navigation label, quiet side and length in screens. A second passage
// (Studio pictures, comparison or installation) can scroll after a sticky one.
pub(crate) const STOPS: [(&str, &str, &str, &str); 9] = [
    ("title", "Atoll", "left", "1.7"),
    ("raise", "Start the network", "left", "2.6"),
    ("arena", "Make a game", "top", "2"),
    ("workshop", "Paint an item", "top", "2"),
    ("map", "Explore a map", "top", "2.6"),
    ("tern", "Tern and Studio", "left", "5.5"),
    ("deep", "Bot tests", "left", "3.6"),
    ("chart", "What works today", "left", "2"),
    ("dawn", "Get started", "middle", "2"),
];

pub(crate) fn home(publish: Option<&Publish>, single: bool) -> Element {
    let repo = repository(publish);
    let stops = STOPS.map(|(name, _, side, _)| {
        let contents = match name {
            "title" => title(repo, publish),
            "raise" => raise(),
            "arena" => controls::arena(),
            "workshop" => controls::workshop(),
            "map" => controls::map(),
            "tern" => studio::tour(single),
            "deep" => landing::measurements(single),
            "chart" => landing::chart(),
            "dawn" => landing::dawn(repo),
            _ => unreachable!("all page stops have a scene"),
        };
        rsx! {
            section {
                id: name, "data-scene": name, "data-side": side, "data-side-tall": "top",
                aria_labelledby: "{name}-heading",
                picture { class: "still",
                    source { "media": "(orientation: portrait)", "srcset": "voyage/{name}-tall.png" }
                    img {
                        src: "voyage/{name}-wide.png", width: "480", height: "270",
                        alt: "", aria_hidden: "true",
                        loading: if name == "title" { "eager" } else { "lazy" },
                    }
                }
                {contents}
            }
        }
    });
    rsx! {
        a { class: "ui-skip", href: "#main", "Skip to content" }
        canvas { id: "world", aria_hidden: "true" }
        nav { class: "gauge", aria_label: "On this page",
            for (name, label, _, _) in STOPS {
                a { href: "#{name}", span { "{label}" } }
            }
        }
        button { class: "live pause key", "data-pause": "", aria_pressed: "false",
            aria_label: "Pause animation", title: "Pause animation",
            span { class: "mute", Icon { glyph: Glyph::Pause, size: 20 } }
            span { class: "waves", Icon { glyph: Glyph::Play, size: 20 } }
        }
        button { class: "live sound key", "data-sound": "", aria_pressed: "false",
            aria_label: "Sound", title: "Sound",
            svg { view_box: "0 0 16 16", width: "24", height: "24", fill: "currentColor", "aria-hidden": "true",
                path { d: "M1 6h3V5h1V4h1V3h2v10H6v-1H5v-1H4v-1H1z" }
                path { class: "mute", d: "M10 6h1v1h1v1h1V7h1V6h1v2h-1v1h1v2h-1v-1h-1V9h-1v1h-1v1h-1V9h1V8h-1z" }
                path { class: "waves", d: "M10 5h1v1h1v4h-1v1h-1V9h1V7h-1zM12 3h1v1h1v1h1v6h-1v1h-1v1h-1v-2h1v-1h1V6h-1V5h-1z" }
            }
        }
        main { id: "main", tabindex: "-1", class: "voyage",
            for stop in stops { {stop} }
        }
    }
}

fn title(repo: &str, publish: Option<&Publish>) -> Element {
    let invite = publish.and_then(|config| config.join.as_ref());
    rsx! {
        div { class: "words opening",
            header { Brand {} }
            Headline {}
            div { class: "welcome panel",
                p { "{INTRO}" }
                div { class: "actions",
                    CodeLink { repo: repo.to_string() }
                    a { class: "key explore", href: "#raise",
                        "Look around" Icon { glyph: Glyph::ArrowDown, size: 20 }
                    }
                    if let Some(join) = invite {
                        a { class: "join", href: "{join.link}", "{join.label}" }
                    }
                }
                p { class: "note",
                    "Free and open source. Early version for Java Edition {JAVA}."
                }
            }
        }
    }
}

#[component]
fn CodeLink(repo: String) -> Element {
    rsx! {
        Button {
            label: "Get the code", href: repo, size: ControlSize::Large,
            variant: ButtonVariant::Game,
        }
    }
}

fn raise() -> Element {
    rsx! {
        div { class: "words port",
            h2 { id: "raise-heading",
                span { "One command," } " " span { "a whole network" }
            }
            div { class: "panel terminal",
                div { class: "bar",
                    Icon { glyph: Glyph::Terminal, size: 20 } "Terminal"
                }
                pre {
                    span { aria_hidden: "true", "$ " }
                    code { "./atoll up" }
                    samp { "\n\n{READY}" }
                }
            }
            p { class: "ribbon",
                "The proxy, lobby and Studio start together. No Java, database or containers to set up on the server."
            }
        }
    }
}
