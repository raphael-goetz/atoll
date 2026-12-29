//! Native controls send small, typed values to the three playable scenes.

use atoll_ui::{Glyph, Icon};
use dioxus::prelude::*;

use super::{figure, items::item, view};

pub(super) fn arena() -> Element {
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
        section { id: "arena", class: "wide stop",
            div { class: "banner",
                {figure("runner-red")}
                h2 { "Make a game " span { "without code" } }
            }
            div { class: "pair",
                div { class: "stack",
                    p { class: "static", "In Studio you can change the rules of these three games." }
                    p { class: "live", "Try a rule here. Bots play this demo on the page." }
                    div { class: "game stack panel",
                        div { class: "choices", role: "group", aria_label: "Game", "data-one": "",
                            for (n, (name, picture)) in templates.into_iter().enumerate() {
                                div { class: "template",
                                    button { class: "live key", "data-say": "arena:game={n}",
                                        aria_pressed: "{n == 0}", aria_label: name,
                                    }
                                    {item(picture)}
                                    span { "{name}" }
                                }
                            }
                        }
                        for (title, field, max, initial) in rules {
                            div { class: "rule {field}",
                                label { r#for: field, "{title}" }
                                div { class: "stepper",
                                    button { class: "key", "data-step": "-1", aria_label: "Decrease {title}", "−" }
                                    input { id: field, r#type: "number", min: "1", max: "{max}", step: "1",
                                        value: "{initial}", "data-say": "arena:{field}",
                                    }
                                    button { class: "key", "data-step": "1", aria_label: "Increase {title}", "+" }
                                }
                            }
                        }
                        div { class: "live score",
                            b { "Live match" }
                            strong { "data-tell": "arena:score", "Red 0 · Blue 0" }
                            span { "data-tell": "arena:state", "First to 3" }
                        }
                        div { class: "live publish",
                            button { class: "key action", "data-say": "arena:update=1", "Update for players" }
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
                        p { class: "static note", "In Capture, two teams race to hold a hill. In Ring, push the other team out. In Parkour, the fastest run wins." }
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
        section { class: "wide stop", id: "workshop",
            div { class: "workbench pair",
                div { class: "easel",
                    {view("workshop", "half", "0.5")}
                    p { class: "live held",
                        strong { "data-tell": "workshop:item", "A sword with a bright blue blade." }
                        span { "data-tell": "workshop:held", aria_live: "polite", aria_atomic: "true" }
                        span { class: "key-help", "Use the arrow keys to move and Space to paint." }
                    }
                }
                div { class: "stack",
                    h2 { "Make things players have never seen" }
                    p { "In Studio, give an item a picture. Atoll builds a resource pack players can accept when they join. No mod needed." }
                    p { class: "live try", "Try it here. Pick a colour and paint on the grid." }
                    div { class: "live panel paintbox",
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
                            button { class: "key", "data-say": "workshop:undo=1", "Undo" }
                            button { class: "key", "data-say": "workshop:mirror", aria_pressed: "false", "Mirror" }
                            button { class: "key", "data-say": "workshop:clear=1", "Clear" }
                        }
                        details {
                            summary { "Choose an item" Icon { glyph: Glyph::ChevronDown } }
                            div { class: "tools", role: "group", aria_label: "Starting picture", "data-one": "",
                                for (n, name) in ["Sword", "Lantern", "Fish", "Cake", "Crystal", "Wizard’s hat"].into_iter().enumerate() {
                                    button { class: "key", "data-say": "workshop:item={n}", aria_pressed: "{n == 0}", "{name}" }
                                }
                            }
                        }
                    }
                }
                {figure("painter")}
            }
        }
    }
}

pub(super) fn map() -> Element {
    rsx! {
        section { class: "wide pair stop", id: "map",
            div { class: "stack",
                h2 { "See every map " span { "in your browser" } }
                p { "Fly over a saved world, turn it around or lift the roof to look inside." }
                div { class: "live panel map-tools",
                    button { class: "key", "data-say": "map:turn=-15", aria_label: "Turn left",
                        Icon { glyph: Glyph::ArrowLeft, size: 20 }
                    }
                    label { "Look inside"
                        input { r#type: "range", min: "0", max: "100", value: "0", "data-say": "map:cut" }
                    }
                    button { class: "key", "data-say": "map:turn=15", aria_label: "Turn right",
                        Icon { glyph: Glyph::ArrowRight, size: 20 }
                    }
                }
                p { class: "live note", "Drag the island to turn it." }
            }
            {view("map", "half", "0.5")}
        }
    }
}
