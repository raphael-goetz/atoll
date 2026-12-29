//! Native controls send small, typed values to the three playable scenes.
//! Until the first frame there is no promise of an action we cannot deliver.

use atoll_ui::{Glyph, Icon};
use dioxus::prelude::*;

pub(super) fn arena() -> Element {
    let rules = [
        ("Points to win", "target", 100, 3),
        ("Best of", "rounds", 9, 3),
        ("Runs per player", "runs", 10, 2),
    ];
    rsx! {
        div { class: "words overhead",
            h2 { id: "arena-heading",
                span { "Make a game" } " " span { "without writing code" }
            }
            p { class: "ribbon",
                "Pick a template and set the rules. Bots test each update before players get it."
            }
            div { class: "live panel game",
                div { class: "choices", role: "group", aria_label: "Game", "data-one": "",
                    for (n, name) in ["Capture", "Ring", "Parkour"].into_iter().enumerate() {
                        button { class: "key", "data-say": "arena:game={n}", aria_pressed: "{n == 0}", "{name}" }
                    }
                }
                for (title, field, max, initial) in rules {
                    label { class: "rule {field}", "{title}"
                        input {
                            r#type: "number", min: "1", max: "{max}", step: "1",
                            value: "{initial}", "data-say": "arena:{field}",
                        }
                    }
                }
                button { class: "key action", "data-say": "arena:update=1", "Update for players" }
                div { class: "score",
                    strong { "data-tell": "arena:score", aria_live: "polite", aria_atomic: "true", "Red 0 · Blue 0" }
                    span { "data-tell": "arena:state" }
                    span { "This match runs in your browser." }
                }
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
        div { class: "words overhead",
            h2 { id: "workshop-heading",
                span { "Make things" } " " span { "players have never seen" }
            }
            p { class: "ribbon",
                "Upload your picture in Studio. Atoll builds a resource pack players can accept when they join. No mod needed."
            }
            div { class: "live panel paintbox",
                p { "Try it. Paint an item." }
                div { class: "swatches", role: "group", aria_label: "Paint colour", "data-one": "",
                    for (n, name) in COLOURS.into_iter().enumerate() {
                        button {
                            title: name, aria_label: name, "data-say": "workshop:colour={n}",
                            aria_pressed: "{n == 0}",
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
                p { class: "held", "data-tell": "workshop:held", aria_live: "polite", aria_atomic: "true" }
            }
            button {
                "data-paint": "", aria_label: "Paint on the grid. Move with the arrow keys and press Space to paint.",
            }
        }
    }
}

pub(super) fn map() -> Element {
    rsx! {
        div { class: "words overhead",
            h2 { id: "map-heading", span { "See every map" } " " span { "in your browser" } }
            p { class: "ribbon", "Fly over a saved world or lift the roof to look inside." }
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
        }
    }
}
