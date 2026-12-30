//! Native controls send small, typed values to the three playable scenes.

use atoll_ui::{
    ControlSize, Glyph, Icon, NumberField, Section, SectionHeader, Slider, SliderValue, TagTone,
};
use dioxus::prelude::*;

use super::{items::item, view};

#[component]
pub(super) fn Arena() -> Element {
    let rules = [
        ("Points to win", "target", 100, 3),
        ("Best of", "rounds", 9, 3),
        ("Runs per player", "runs", 10, 2),
    ];
    let templates = [
        ("Capture", "arena"),
        ("Ring", "ring"),
        ("Parkour", "parkour"),
    ];
    rsx! {
        Section { id: "arena", reveal: false,
            div { class: "pair flip",
                div { class: "story",
                    SectionHeader { eyebrow: "Games", tone: TagTone::Red, title: "Make a game without code" }
                    div { class: "swap intro-copy",
                        p { class: "static", "In Studio you can change the rules of these three games." }
                        p { class: "live", "Try a rule here. Bots play this demo on the page." }
                    }
                    div { class: "game ui-bento-card",
                        div { class: "choices", role: "group", aria_label: "Game", "data-one": "",
                            for (n, (name, picture)) in templates.into_iter().enumerate() {
                                div { class: "template",
                                    button { class: "live ui-btn", "data-variant": "secondary", "data-say": "arena:game={n}",
                                        aria_pressed: "{n == 0}", aria_label: name,
                                    }
                                    {item(picture)}
                                    span { "{name}" }
                                }
                            }
                        }
                        div { class: "swap",
                            div { class: "live demo",
                                for (title, field, max, initial) in rules {
                                    div { class: "rule {field}",
                                        NumberField {
                                            id: field, label: title, value: "{initial}", min: 1, max,
                                            size: ControlSize::Large, on_edit: |_| {},
                                        }
                                    }
                                }
                                div { class: "score",
                                    b { "Live match" }
                                    strong { "data-tell": "arena:score", "Red 0 · Blue 0" }
                                    span { "data-tell": "arena:state", "First to 3" }
                                }
                                div { class: "publish",
                                    button { class: "ui-btn", "data-variant": "primary", "data-size": "lg", "data-say": "arena:update=1", "Update for players" }
                                    span { "data-bot-status": "", role: "status", aria_live: "polite", aria_atomic: "true" }
                                    div {
                                        b { "Bot test" }
                                        ul { "data-tell-class": "arena:checks", aria_hidden: "true",
                                            for step in ["Bots joined", "Round played", "Ready for players"] {
                                                li { Icon { glyph: Glyph::Check } "{step}" }
                                            }
                                        }
                                    }
                                }
                            }
                            p { class: "static note", "In Capture, two teams race to hold a hill. In Ring, push the other team out. In Parkour, the fastest run wins." }
                        }
                    }
                }
                {view("arena", "half", "0.5")}
            }
        }
    }
}

const COLOURS: [&str; 13] = [
    "Pearl",
    "Gold",
    "Tangerine",
    "Coral",
    "Rose",
    "Orchid",
    "Iris",
    "Ocean",
    "Lagoon",
    "Jade",
    "Lime",
    "Midnight",
    "Eraser",
];

pub(super) fn workshop() -> Element {
    rsx! {
        Section { id: "workshop", reveal: false,
            div { class: "pair workbench",
                div { class: "easel",
                    {view("workshop", "half", "0.5")}
                    p { class: "live held",
                        strong { "data-tell": "workshop:item", "A sword with a bright blue blade." }
                        span { "data-tell": "workshop:held", aria_live: "polite", aria_atomic: "true" }
                        span { class: "key-help", "Use the arrow keys to move and Space to paint." }
                    }
                }
                div { class: "story",
                    SectionHeader { eyebrow: "Items", tone: TagTone::Pink, title: "Make things players have never seen",
                        lead: "In Studio, give an item a picture. Atoll builds a resource pack players can accept when they join. No mod needed."
                    }
                    p { class: "live try", "Try it here. Pick a colour and paint on the grid." }
                    div { class: "live ui-bento-card paintbox",
                        div { class: "swatches", role: "radiogroup", aria_label: "Paint colour",
                            for (n, name) in COLOURS.into_iter().enumerate() {
                                label { title: name,
                                    input { r#type: "radio", name: "colour", value: "{n}", checked: n == 0,
                                        aria_label: name, "data-say": "workshop:colour={n}",
                                    }
                                    if n == 12 { "Erase" } else { span { aria_hidden: "true" } }
                                }
                            }
                        }
                        div { class: "tools",
                            button { class: "ui-btn", "data-variant": "secondary", "data-say": "workshop:undo=1", "Undo" }
                            button { class: "ui-btn", "data-variant": "secondary", "data-say": "workshop:mirror", aria_pressed: "false", "Mirror" }
                            button { class: "ui-btn", "data-variant": "secondary", "data-say": "workshop:clear=1", "Clear" }
                        }
                        details {
                            summary { "Choose an item" Icon { glyph: Glyph::ChevronDown } }
                            div { class: "tools", role: "group", aria_label: "Starting picture", "data-one": "",
                                for (n, name) in ["Sword", "Lantern", "Fish", "Cake", "Crystal", "Wizard’s hat"].into_iter().enumerate() {
                                    button { class: "ui-btn", "data-variant": "secondary", "data-say": "workshop:item={n}", aria_pressed: "{n == 0}", "{name}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Map() -> Element {
    rsx! {
        Section { id: "map", reveal: false,
            div { class: "pair flip",
            div { class: "story",
                SectionHeader { eyebrow: "Maps", tone: TagTone::Yellow, title: "See every map in your browser",
                    lead: "Fly over a saved world, turn it around or lift the roof to look inside."
                }
                div { class: "live ui-bento-card map-tools",
                    button { class: "ui-btn", "data-variant": "secondary", "data-say": "map:turn=-15", aria_label: "Turn left",
                        Icon { glyph: Glyph::ArrowLeft, size: 20 }
                    }
                    Slider {
                        id: "cut", label: "Look inside", value: SliderValue::Single(0),
                        size: ControlSize::Large, on_change: |_| {},
                    }
                    button { class: "ui-btn", "data-variant": "secondary", "data-say": "map:turn=15", aria_label: "Turn right",
                        Icon { glyph: Glyph::ArrowRight, size: 20 }
                    }
                }
                div { class: "swap",
                    p { class: "live note", role: "status", aria_atomic: "true", "data-map-status": "", "Drag the island to turn it." }
                    p { class: "static note", {atoll_voyage::scenes::map::cut_label(0)} }
                }
            }
            {view("map", "half", "0.5")}
            }
        }
    }
}
