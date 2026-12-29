//! A normal document. The optional program replaces only the framed stills.

mod controls;
mod items;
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

// Scene, slot name, link to the live controls and link to the still example.
pub(crate) const STAGE: [(&str, &str, &str, &str); 6] = [
    (
        "title",
        "The network",
        "See what starts together",
        "See what starts together",
    ),
    ("arena", "Games", "Try the game", "See the games"),
    ("workshop", "Items", "Paint an item", "See how items work"),
    ("map", "Maps", "Explore the map", "See the map"),
    ("tern", "Tern", "Try a conversation", "Read a conversation"),
    ("deep", "Numbers", "Check the results", "Check the results"),
];

pub(crate) fn home(publish: Option<&Publish>, single: bool) -> Element {
    let repo = repository(publish);
    rsx! {
        a { class: "ui-skip", href: "#main", "Skip to content" }
        {header(repo)}
        main { id: "main", tabindex: "-1", class: "voyage",
            {title(publish)}
            {raise()}
            {controls::arena()}
            {controls::workshop()}
            {studio::tour(single)}
            {controls::map()}
            {studio::conversation()}
            {landing::measurements(single)}
            {landing::chart()}
            {landing::dawn(repo)}
        }
    }
}

fn sections() -> Element {
    let links = [
        ("arena", "Games"),
        ("studio", "Studio"),
        ("deep", "Numbers"),
        ("chart", "Status"),
        ("build", "Guide"),
    ];
    rsx! {
        nav { class: "links", aria_label: "On this page",
            for (id, name) in links { a { href: "#{id}", "{name}" } }
        }
    }
}

fn header(repo: &str) -> Element {
    // Only the visible nav participates in keyboard order. On narrow screens
    // it follows the button on a new line, even in browsers without reading-flow.
    rsx! {
        header { class: "topbar",
            div { class: "wide",
                Brand { home: "#title" }
                {sections()}
                CodeLink { repo: repo.to_owned() }
                {sections()}
            }
        }
    }
}

fn title(publish: Option<&Publish>) -> Element {
    let invite = publish.and_then(|config| config.join.as_ref());
    rsx! {
        section { class: "wide opening", id: "title", aria_labelledby: "title-heading",
            div { class: "intro",
                Headline {}
                div { class: "welcome",
                    p { "{INTRO}" }
                    div { class: "actions",
                        CodeLink { repo: "#build" }
                        a { class: "key explore", href: "#raise",
                            "Look around" Icon { glyph: Glyph::ArrowDown, size: 20 }
                        }
                        if let Some(join) = invite {
                            a { class: "join", href: "{join.link}", "{join.label}" }
                        }
                    }
                    p { class: "note",
                        "Free and open source. " a { href: "#chart", "Pre-alpha" } " for Java Edition {JAVA} only."
                    }
                }
            }
            {stage()}
        }
    }
}

fn stage() -> Element {
    rsx! {
        div { class: "stage", "data-stage-group": "", "data-now": "title",
            div { class: "frame",
                div { class: "view hero", "data-view": "title", "data-stage": "", "data-side": "middle", "data-at": "play",
                    for (name, _, _, _) in STAGE {
                        img { class: "still", "data-picture": name, src: "voyage/{name}-hero.png",
                            width: "400", height: "190", alt: "", aria_hidden: "true",
                            loading: if name == "title" { "eager" } else { "lazy" },
                        }
                    }
                }
            }
            div { class: "playback",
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
            }
            div { class: "selector",
                div { class: "belt panel", role: "group", aria_label: "Explore Atoll",
                    for (i, (name, label, _, _)) in STAGE.into_iter().enumerate() {
                        div { class: "slot",
                            button { class: "live", "data-show": name, aria_label: label, aria_describedby: "caption-{name}",
                                aria_pressed: "{i == 0}", "aria-keyshortcuts": "{i + 1}",
                            }
                            input { class: "static", r#type: "radio", name: "picture", value: name,
                                aria_label: label, aria_describedby: "caption-{name}", checked: i == 0,
                            }
                            {items::item(name)}
                            span { class: "tip", aria_hidden: "true", "{i + 1} · {label}" }
                        }
                    }
                }
                div { class: "captions panel",
                    for (name, label, action, still) in STAGE {
                        p { "data-caption": name,
                            strong { "{label}" }
                            a { id: "caption-{name}", href: if name == "title" { "#raise".to_owned() } else { format!("#{name}") },
                                span { class: "live", "{action}" }
                                span { class: "static", "{still}" }
                                Icon { glyph: Glyph::ArrowDown, size: 16 }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CodeLink(repo: String) -> Element {
    rsx! {
        Button {
            label: if repo == "#build" { "Build Atoll" } else { "Get the code" },
            href: repo, size: ControlSize::Large,
            variant: ButtonVariant::Game,
        }
    }
}

/// Keep each view at its final size while images decode or the program starts.
fn view(name: &str, shape: &str, progress: &str) -> Element {
    let (width, height) = match shape {
        "hero" => (400, 190),
        "small" => (130, 110),
        _ => (200, 150),
    };
    rsx! {
        div { class: "frame",
            div { class: "view {shape}", "data-view": name, "data-side": "middle", "data-at": progress,
                img { class: "still", src: "voyage/{name}-{shape}.png",
                    width: "{width}", height: "{height}", alt: "", aria_hidden: "true", loading: "lazy",
                }
                if name == "workshop" {
                    button { class: "live", "data-paint": "",
                        aria_label: "Paint on the grid. Move with the arrow keys and press Space to paint.",
                    }
                }
            }
        }
    }
}

fn figure(name: &str) -> Element {
    rsx! {
        span { class: "figure", "data-figure": name, aria_hidden: "true",
            img { class: "still", src: "voyage/figures/{name}.png", alt: "", aria_hidden: "true", loading: "lazy" }
        }
    }
}

fn raise() -> Element {
    let services = [
        (
            Glyph::Servers,
            "Proxy and lobby",
            "One address for everyone.",
        ),
        (Glyph::Play, "Games", "Start more arenas as they fill."),
        (Glyph::Overview, "Studio", "Run it all in your browser."),
        (Glyph::Clock, "Backups", "Set up a schedule in Studio."),
    ];
    rsx! {
        section { class: "wide stop", id: "raise",
            div { class: "pair",
                div { class: "stack",
                    h2 { "One command," br {} span { "a whole network" } }
                    p { "The proxy, lobby and Studio start together. No Java, database or containers to set up on the server." }
                    div { class: "panel terminal",
                        div { class: "bar", Icon { glyph: Glyph::Terminal, size: 20 } "Terminal" }
                        pre {
                            span { aria_hidden: "true", "$ " }
                            code { "./atoll up" }
                            samp { "\n\n{READY}" }
                        }
                    }
                }
                {view("raise", "half", "scroll")}
            }
            dl { class: "services",
                for (glyph, name, line) in services {
                    div { class: "panel",
                        dt { Icon { glyph, size: 20 } "{name}" }
                        dd { "{line}" }
                    }
                }
            }
        }
    }
}
