//! A normal document. The optional program replaces only the framed stills.

mod controls;
mod items;
mod landing;
mod studio;

use atoll_ui::{
    Button, ButtonVariant, ControlSize, Feature, FeatureGrid, Glyph, Icon, Reveal, Section,
    SectionHeader, TagTone,
};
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
        {header(repo, "", &crate::docs::overview(repo, single), false)}
        main { id: "main", tabindex: "-1", class: "voyage",
            {title(publish, single)}
            {raise()}
            controls::Arena {}
            {controls::workshop()}
            studio::StudioTour { single }
            controls::Map {}
            {studio::conversation(single)}
            {landing::measurements(single)}
            {landing::chart()}
            {landing::dawn(repo, single)}
        }
    }
}

pub(crate) fn sign(name: &str) -> Element {
    items::item(name)
}

/// The same bar on every page, so that nothing in it moves on the way to
/// another one. `front` is the address of the home page and empty on it.
pub(crate) fn header(repo: &str, front: &str, docs: &str, reading: bool) -> Element {
    let links = [
        ("arena", "Games"),
        ("studio", "Studio"),
        ("deep", "Numbers"),
        ("chart", "Status"),
    ];
    let top = if front.is_empty() { "#title" } else { front };
    rsx! {
        header { class: "topbar",
            div { class: "wide",
                Brand { home: top.to_owned() }
                nav { class: "links", aria_label: "Site",
                    for (id, name) in links { a { href: "{front}#{id}", "{name}" } }
                    a { href: docs, aria_current: reading.then_some("true"), "Docs" }
                }
                CodeLink { repo: repo.to_owned(), small: true }
            }
        }
    }
}

fn title(publish: Option<&Publish>, single: bool) -> Element {
    let invite = publish.and_then(|config| config.join.as_ref());
    rsx! {
        section { class: "opening", id: "title", aria_labelledby: "title-heading",
            div { class: "wide intro",
                Headline {}
                div { class: "welcome",
                    p { "{INTRO}" }
                    div { class: "actions",
                        CodeLink { repo: "#build" }
                        a { class: "ui-btn explore", "data-variant": "secondary", "data-size": "lg", href: "#raise",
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
            {stage(single)}
        }
    }
}

/// HTML picks the first matching crop. Match both the renderer's pixel
/// scale and the height breakpoints in the opening, largest first.
fn panorama() -> Element {
    let heights = [
        (1020, 190),
        (900, 160),
        (850, 150),
        (780, 140),
        (710, 120),
        (0, 100),
    ];
    let widths = [
        (2240, 854),
        (1680, 640),
        (1360, 480),
        (1152, 427),
        (769, 342),
    ];
    rsx! {
        source { "media": "(min-width:3200px)", "srcset": "voyage/title-960x143.png" }
        source { "media": "(min-width:2561px)", "srcset": "voyage/title-640x143.png" }
        for (min_w, w) in widths {
            for (min_h, h) in heights {
                source { "media": "(min-width:{min_w}px) and (min-height:{min_h}px)", "srcset": "voyage/title-{w}x{h}.png" }
            }
        }
        source { "media": "(min-width:580px) and (min-height:960px)", "srcset": "voyage/title-384x240.png" }
        source { "media": "(min-width:580px)", "srcset": "voyage/title-384x150.png" }
        source { "media": "(min-width:358px) and (min-height:800px)", "srcset": "voyage/title-195x180.png" }
        source { "media": "(min-width:358px)", "srcset": "voyage/title-195x150.png" }
        source { "media": "(max-width:357px)", "srcset": "voyage/title-160x150.png" }
    }
}

fn stage(single: bool) -> Element {
    rsx! {
        div { class: "stage", "data-stage-group": "", "data-now": "title",
            div { class: "view hero", "data-view": "title", "data-stage": "", "data-side": "middle", "data-at": "play",
                picture {
                    if !single { {panorama()} }
                    img { class: "still", "data-picture": "title", src: "voyage/title-hero.png",
                        width: "400", height: "190", alt: "", aria_hidden: "true", loading: "eager",
                    }
                }
                for (name, _, _, _) in STAGE.into_iter().skip(1) {
                    img { class: "still", "data-picture": name, src: "voyage/{name}-hero.png",
                        width: "400", height: "190", alt: "", aria_hidden: "true", loading: "lazy",
                    }
                }
            }
            div { class: "selector",
                div { class: "belt", role: "group", aria_label: "Explore Atoll",
                    for (i, (name, label, _, _)) in STAGE.into_iter().enumerate() {
                        div { class: "ui-item-slot",
                            button { class: "live", "data-show": name, title: "{label} ({i + 1})",
                                aria_label: label, aria_describedby: "caption-{name}",
                                aria_pressed: "{i == 0}", "aria-keyshortcuts": "{i + 1}",
                            }
                            input { class: "static", r#type: "radio", name: "picture", value: name, title: label,
                                aria_label: label, aria_describedby: "caption-{name}", checked: i == 0,
                            }
                            {items::item(name)}
                        }
                    }
                }
                div { class: "captions",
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
                div { class: "playback",
                    button { class: "live pause ui-btn", "data-square": "true", "data-size": "lg", "data-variant": "secondary", "data-pause": "", aria_pressed: "false",
                        aria_label: "Pause animation", title: "Pause animation",
                        span { class: "mute", Icon { glyph: Glyph::Pause, size: 20 } }
                        span { class: "waves", Icon { glyph: Glyph::Play, size: 20 } }
                    }
                    button { class: "live sound ui-btn", "data-square": "true", "data-size": "lg", "data-variant": "secondary", "data-sound": "", aria_pressed: "false",
                        aria_label: "Sound", title: "Sound",
                        svg { view_box: "0 0 16 16", width: "24", height: "24", fill: "currentColor", "aria-hidden": "true",
                            path { d: "M1 6h3V5h1V4h1V3h2v10H6v-1H5v-1H4v-1H1z" }
                            path { class: "mute", d: "M10 6h1v1h1v1h1V7h1V6h1v2h-1v1h1v2h-1v-1h-1V9h-1v1h-1v1h-1V9h1V8h-1z" }
                            path { class: "waves", d: "M10 5h1v1h1v4h-1v1h-1V9h1V7h-1zM12 3h1v1h1v1h1v6h-1v1h-1v1h-1v-2h1v-1h1V6h-1V5h-1z" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CodeLink(repo: String, #[props(default)] small: bool) -> Element {
    let build = repo == "#build";
    rsx! {
        Button {
            label: if build { "Build Atoll" } else { "Get the code" },
            href: repo, size: if small { ControlSize::Medium } else { ControlSize::Large },
            variant: if build { ButtonVariant::Game } else { ButtonVariant::Primary },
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
        div { class: "scene",
            {match name {
                "arena" => figure("runner-red"),
                "workshop" => figure("painter"),
                _ => rsx! {},
            }}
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

/// Both command examples use the same pane. Only the complete setup
/// sequence offers Copy, with feedback next to the button that invoked it.
fn terminal_header(copy: Option<&str>) -> Element {
    rsx! {
        div { class: "ui-pane-bar",
            Icon { glyph: Glyph::Terminal, size: 20 }
            span { "Terminal" }
            if let Some(id) = copy {
                span { "data-copy-status": "", role: "status", aria_atomic: "true" }
                button { class: "tool ui-btn", "data-variant": "secondary", "data-copy": id, aria_describedby: id,
                    Icon { glyph: Glyph::Copy, size: 20 } "Copy"
                }
            }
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
        Section { id: "raise", reveal: false,
            div { class: "pair",
                div { class: "story",
                    SectionHeader { eyebrow: "Start", tone: TagTone::Green, title: "One command, a whole network",
                        lead: "The proxy, lobby and Studio start together. No Java, database or containers to set up on the server."
                    }
                    div { class: "ui-bento-card terminal",
                        {terminal_header(None)}
                        Reveal {
                            pre {
                                span { aria_hidden: "true", "$ " }
                                code { "./atoll up" }
                                samp {
                                    "\n\n"
                                    for (index, line) in READY.lines().enumerate() {
                                        if index > 0 { "\n" }
                                        if let Some((address, hint)) = line.split_once(", ") {
                                            span { class: "endpoint", "{address}, " span { "{hint}" } }
                                        } else {
                                            "{line}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                {view("raise", "half", "scroll")}
            }
            FeatureGrid {
                for (glyph, name, line) in services {
                    Feature { icon: glyph, title: name, copy: line }
                }
            }
        }
    }
}
