//! Static examples with original pixel icons and two miniature voxel studies.

use super::*;
use crate::{EmptyKind, EmptyState, FeatureGrid};

#[component]
pub(crate) fn CardsGallery() -> Element {
    rsx! {
        h3 { "Player heads" }
        div { class: "ui-row ui-game-heads",
            for (name, size) in [
                ("Sunfish", 16), ("Sandstone", 24), ("Lime", 32), ("Rope", 48),
                ("Bay", 64), ("Pearl", 96), ("Coral", 128)
            ] {
                figure {
                    PlayerHead { name, size }
                    figcaption { class: "ui-caption", "{size} px" }
                }
            }
        }

        h3 { "Server list" }
        div { class: "ui-game-catalog", id: "game-servers",
            for (name, night, motd, status, state, caption) in [
                ("Driftwood", false, "<aqua>Set sail</aqua> for the reef",
                    ServerStatus::Online { players: 148, capacity: 256, ping_ms: 24 }, "", "Default"),
                ("Night race", true, "§6Round 3 §f· Find the lanterns",
                    ServerStatus::Online { players: 21, capacity: 32, ping_ms: 158 }, "ui-preview-hover", "Hover"),
                ("West watch", true, "§7Builder playtest", ServerStatus::Checking, "ui-preview-focus", "Keyboard focus"),
                ("Skipper’s cove", false, "§7Closed for repairs", ServerStatus::Offline, "ui-preview-press", "Pressed")
            ] {
                div { class: "ui-stack {state}",
                    span { class: "ui-caption", "{caption}" }
                    ServerCard {
                        name, icon: rsx! { IslandIcon { night } }, status, motd, version: "1.21.4",
                        href: "#game-servers"
                    }
                }
            }
        }
        div { class: "ui-row ui-game-signals",
            span { class: "ui-caption", "Ping" }
            for ms in [28, 72, 152, 270, 460] { {ping(Some(ms))} }
            {ping(None)}
        }

        h3 { "Resource packs" }
        div { class: "ui-game-catalog", id: "game-packs",
            for (name, size, layers, status, state, caption) in [
                ("Island kit", "8.4 MiB", 3, PackStatus::Ready, "", "Default"),
                ("Sky lanterns", "2.3 MiB", 2, PackStatus::Building, "ui-preview-hover", "Hover"),
                ("Pearl diver", "720 KiB", 1, PackStatus::Draft, "ui-preview-focus", "Keyboard focus"),
                ("Storm clouds", "9.1 MiB", 4, PackStatus::Failed, "ui-preview-press", "Pressed")
            ] {
                div { class: "ui-stack {state}",
                    span { class: "ui-caption", "{caption}" }
                    PackCard {
                        name, icon: rsx! { Parcel { status } }, href: "#game-packs",
                        formats: "42–46", size, layers, status
                    }
                }
            }
        }

        h3 { "Models" }
        FeatureGrid {
            ModelCard {
                name: "Hermit crab", media: rsx! { Study { crab: true } },
                tags: vec![("Creature".into(), TagTone::Pink), ("Animated".into(), TagTone::Neutral)],
                stats: counts(18, 46, 6)
            }
            ModelCard {
                name: "Tide chest", media: rsx! { Study { crab: false } },
                tags: vec![("Prop".into(), TagTone::Blue)],
                stats: counts(3, 14, 2)
            }
            ModelCard {
                name: "Harbor crane",
                media: rsx! {
                    EmptyState {
                        kind: EmptyKind::FirstUse, compact: true, title: "No geometry",
                        guidance: "Add a mesh to preview this model."
                    }
                },
                tags: vec![("Draft".into(), TagTone::Neutral)],
                stats: counts(0, 0, 0)
            }
        }
    }
}

fn counts(bones: u16, cubes: u16, clips: u16) -> Vec<(String, String)> {
    [("Bones", bones), ("Cubes", cubes), ("Clips", clips)]
        .map(|(key, value)| (key.to_owned(), value.to_string()))
        .into()
}

#[component]
fn IslandIcon(#[props(default)] night: bool) -> Element {
    let (sky, sea, sun) = if night {
        ("#252455", "#215283", "#a9f3ff")
    } else {
        ("#ff8960", "#1689a2", "#fff297")
    };
    rsx! {
        svg { "aria-hidden": "true", view_box: "0 0 16 16", shape_rendering: "crispEdges",
            path { fill: sky, d: "M0 0h16v16H0z" }
            path { fill: sun, d: "M8 5h4v1h1v1h1v3h-1v1H7v-1H6V7h1V6h1zM2 3h2v1H2zM13 1h1v1h-1z" }
            path { fill: sea, d: "M0 10h16v6H0z" }
            path { fill: "#63dacf", d: "M8 10h6v1H8zM10 12h3v1h-3zM6 14h4v1H6zM0 13h3v1H0z" }
            path { fill: "#18243d", d: "M0 12v-2h1V9h3V6H3V5H2V4h2v1h1V3H4V2h2v2h2v1H7v1H5v4h2v1h2v1z" }
            path { fill: "#26665c", d: "M0 5h2v1h2v1H1v1H0zM6 4V3h3v1zM5 6h3v1h1v1H7V7H5z" }
        }
    }
}

#[component]
fn Parcel(status: PackStatus) -> Element {
    let (face, side, top) = match status {
        PackStatus::Ready => ("#21947a", "#146567", "#77ecc4"),
        PackStatus::Building => ("#d8793e", "#8d4241", "#ffcb62"),
        PackStatus::Draft => ("#586de0", "#39459d", "#8dcfff"),
        PackStatus::Failed => ("#be4989", "#793574", "#ff99be"),
    };
    rsx! {
        svg { "aria-hidden": "true", view_box: "0 0 16 16", shape_rendering: "crispEdges",
            path { fill: "#18172e", d: "M0 0h16v16H0z" }
            path { fill: face, d: "M2 4h6v11H6v-1H4v-1H2z" }
            path { fill: side, d: "M8 4h6v9h-2v1h-2v1H8z" }
            path { fill: top, d: "M6 1h4v1h2v1h2v2h-2v1h-2v1H6V6H4V5H2V3h2V2h2z" }
            path { fill: "#fff2bf", d: "M10 2h2v1h-2v1H8v1H6v8H4V5h2V4h2V3h2zM4 2h2v1h2v1H6V3H4zM8 4h2v1h2v1h-2V5H8z" }
            path { fill: "#de9851", d: "M10 6h2v7h-2z" }
        }
    }
}

type Paint = [&'static str; 3];
const CORAL: Paint = ["#ffa355", "#f26140", "#b22e42"];
const TEAL: Paint = ["#5cd6b7", "#258e89", "#155068"];
const GOLD: Paint = ["#ffe182", "#e79a3c", "#a14b30"];
const INK: Paint = ["#394364", "#242643", "#16172d"];

// Project a block from its lower back corner. The two horizontal axes
// descend one screen pixel for every two across.
fn block([x, y, z]: [i32; 3], [w, d, h]: [i32; 3], [top, right, left]: Paint) -> Element {
    let (a, b) = (72 + 2 * (x - y), 56 + x + y - 2 * (z + h));
    rsx! {
        g {
            path { fill: top, d: "M{a} {b}l{2*w} {w}l{-2*d} {d}l{-2*w} {-w}z" }
            path { fill: right, d: "M{a+2*w} {b+w}l{-2*d} {d}v{2*h}l{2*d} {-d}z" }
            path { fill: left, d: "M{a-2*d} {b+d}l{2*w} {w}v{2*h}l{-2*w} {-w}z" }
        }
    }
}

#[component]
fn Study(crab: bool) -> Element {
    let label = if crab {
        "A coral crab with two raised pincers"
    } else {
        "A teal chest with a brass latch"
    };
    rsx! {
        svg { role: "img", "aria-label": label, view_box: "0 0 144 90", shape_rendering: "crispEdges",
            path { fill: "#141624", d: "M0 0h144v90H0z" }
            g { stroke: "#25293c", stroke_width: "0.5",
                for n in -4..10 {
                    path { d: "M0 {n*12}l144 72M144 {n*12}L0 {n*12+72}" }
                }
            }
            if crab {
                for x in [-12, 8] {
                    for y in [-5, 0, 5] {
                        {block([x, y, 0], [4, 3, 4], CORAL)}
                    }
                }
                {block([-9, -6, 3], [18, 12, 6], CORAL)}
                {block([-7, -4, 9], [14, 8, 2], GOLD)}
                for x in [-6, 3] {
                    {block([x, 3, 9], [3, 3, 4], CORAL)}
                    {block([x-1, 2, 13], [5, 5, 4], ["#fff7d3", "#ffe4c5", "#ffbd96"])}
                    {block([x, 6, 13], [3, 2, 3], INK)}
                }
                for x in [-18, 10] {
                    {block([x, 6, 3], [8, 6, 5], CORAL)}
                    {block([x, 6, 8], [3, 6, 4], CORAL)}
                    {block([x+5, 6, 8], [3, 6, 4], CORAL)}
                }
            } else {
                {block([-12, -9, 0], [24, 18, 11], TEAL)}
                {block([-12, -9, 11], [24, 18, 1], INK)}
                {block([-12, -9, 12], [24, 18, 5], TEAL)}
                {block([-12, -7, 17], [24, 14, 2], TEAL)}
                for x in [-10, 7] {
                    {block([x, -10, 0], [3, 20, 17], GOLD)}
                    {block([x, -7, 17], [3, 14, 3], GOLD)}
                }
                {block([-3, 9, 8], [6, 2, 6], INK)}
                {block([-2, 11, 9], [4, 1, 4], GOLD)}
                {block([-1, 12, 10], [2, 1, 2], INK)}
            }
        }
    }
}
