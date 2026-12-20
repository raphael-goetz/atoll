//! Runtime player portraits, server entries and asset cards.

use super::ChatText;
use crate::{Card, Spinner, Tag, TagTone, format_number};
use dioxus::prelude::*;

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub(super) use gallery::CardsGallery;

/// The front of a 64×64 skin, with the transparent hat layer over the face.
/// Use trusted, URL-encoded, same-origin sources in Studio. A pixel portrait
/// shows through while a texture is unavailable. Use `decorative` beside a name.
#[component]
pub fn PlayerHead(
    name: String,
    src: Option<String>,
    #[props(default = 48)] size: u16,
    #[props(default)] decorative: bool,
) -> Element {
    let size = size.clamp(16, 128);
    let name = match name.trim() {
        "" => "Unknown player",
        name => name,
    };
    // A quoted CSS URL must not be able to terminate its string or escape
    // the closing quote. Require unsafe characters to be percent-encoded.
    let texture = src.as_deref().map(str::trim).filter(|url| {
        !url.is_empty()
            && !url.contains(['"', '\\', '<', '>'])
            && !url.chars().any(char::is_control)
    });
    rsx! {
        span {
            class: "ui-player-head",
            role: (!decorative).then_some("img"), aria_label: (!decorative).then_some(name),
            aria_hidden: decorative.then_some("true"),
            ..vec![Attribute::new("--head-size", format!("{size}px"), Some("style"), false)],
            {portrait(name)}
            if let Some(texture) = texture {
                span { class: "ui-player-skin",
                    ..vec![Attribute::new("--head-skin", format!("url(\"{texture}\")"), Some("style"), false)],
                }
            }
        }
    }
}

// Small changes to the cap, face and scarf keep a roster recognizable
// without asking an external portrait service for a player's identity.
fn portrait(name: &str) -> Element {
    let seed = name
        .bytes()
        .fold(0_u32, |n, b| n.wrapping_mul(31).wrapping_add(u32::from(b)));
    let (cap, brim) = match seed % 5 {
        0 => ("#2c78c8", "#8ce4ff"),
        1 => ("#ca485b", "#ffae6b"),
        2 => ("#089487", "#7cf4bf"),
        3 => ("#754ece", "#e0aaff"),
        _ => ("#cf742d", "#ffe674"),
    };
    let (face, shade) = match (seed / 5) % 3 {
        0 => ("#e9a365", "#a7644c"),
        1 => ("#ffd4a2", "#e79774"),
        _ => ("#c48263", "#8c4d48"),
    };
    let patch = if seed & 1 == 0 { 1 } else { 5 };
    rsx! {
        svg { "aria-hidden": "true", view_box: "0 0 8 8", shape_rendering: "crispEdges",
            path { fill: "#22213c", d: "M0 0h8v8H0z" }
            path { fill: face, d: "M1 2h6v5H1z" }
            path { fill: shade, d: "M1 3h6v1H2v2H1zM3 6h2v1H3z" }
            path { fill: cap, d: "M0 1h1V0h6v1h1v2H0zM1 7h6v1H1z" }
            path { fill: brim, d: "M0 2h8v1H0zM2 7h2v1H2z" }
            rect { x: "{patch}", y: "0", width: "2", height: "1", fill: brim }
            path { fill: "#fffbea", d: "M1 4h2v1H1zM5 4h2v1H5z" }
            path { fill: "#22213c", d: "M2 4h1v1H2zM5 4h1v1H5z" }
        }
    }
}

/// A server list sample. Pending and offline servers have no current counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerStatus {
    /// A successful response.
    Online {
        /// Players connected now.
        players: u32,
        /// Advertised slot limit.
        capacity: u32,
        /// Round-trip latency in milliseconds.
        ping_ms: u32,
    },
    /// No response from the server.
    Offline,
    /// Waiting for the first sample.
    Checking,
}

/// A server list entry with a formatted message and an optional destination.
/// Pass a square image with alt text or an SVG in `icon`.
#[component]
pub fn ServerCard(
    name: String,
    icon: Element,
    motd: String,
    version: String,
    status: ServerStatus,
    href: Option<String>,
) -> Element {
    let sample = match status {
        ServerStatus::Online {
            players,
            capacity,
            ping_ms,
        } => rsx! {
            div { class: "ui-row ui-server-sample",
                span { "{format_number(players)} / {format_number(capacity)} players" }
                {ping(Some(ping_ms))}
            }
        },
        ServerStatus::Offline => ping(None),
        ServerStatus::Checking => rsx! { Spinner { label: "Checking server" } },
    };
    rsx! {
        div { class: "ui-game-entry ui-server-card",
            Card { title: name, href, media: icon, action: sample,
                div { class: "ui-row ui-server-detail",
                    ChatText { text: motd }
                    span { class: "ui-game-meta", "Version {version}" }
                }
            }
        }
    }
}

fn ping(ms: Option<u32>) -> Element {
    let level = match ms {
        None => 0,
        Some(0..50) => 5,
        Some(50..100) => 4,
        Some(100..200) => 3,
        Some(200..400) => 2,
        Some(_) => 1,
    };
    let (label, text) = match ms {
        Some(ms) => {
            let ms = format_number(ms);
            (
                format!("Ping {ms} milliseconds, {level} of 5 bars"),
                format!("{ms} ms"),
            )
        }
        None => (
            "Offline, ping unavailable".to_string(),
            "Offline".to_string(),
        ),
    };
    rsx! {
        span { class: "ui-ping", role: "img", aria_label: label, "data-level": "{level}",
            svg { "aria-hidden": "true", view_box: "0 0 14 10", width: "28", height: "20", shape_rendering: "crispEdges",
                for i in 0..5 {
                    rect { x: "{i * 3}", y: "{8 - i * 2}", width: "2", height: "{2 + i * 2}",
                        fill: if i < level { "currentColor" } else { "var(--border)" } }
                }
                if ms.is_none() {
                    path { fill: "currentColor", d: "M2 0h2v2H2zM10 0h2v2h-2zM4 2h2v2H4zM8 2h2v2H8zM6 4h2v2H6zM4 6h2v2H4zM8 6h2v2H8zM2 8h2v2H2zM10 8h2v2h-2z" }
                }
            }
            "{text}"
        }
    }
}

/// Resource pack build state, displayed as a labeled tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackStatus {
    /// Local changes awaiting a build.
    Draft,
    /// Build in progress.
    Building,
    /// Build available for distribution.
    Ready,
    /// Build failed.
    Failed,
}

/// A resource pack summary. Supply the formatted range in `formats` (including
/// minor versions when applicable) and the unit in `size`, for example “8 MiB”.
#[component]
pub fn PackCard(
    name: String,
    icon: Element,
    formats: String,
    size: String,
    layers: u32,
    status: PackStatus,
    href: Option<String>,
) -> Element {
    let tone = match status {
        PackStatus::Draft => TagTone::Neutral,
        PackStatus::Building => TagTone::Amber,
        PackStatus::Ready => TagTone::Green,
        PackStatus::Failed => TagTone::Red,
    };
    let unit = if layers == 1 { "layer" } else { "layers" };
    rsx! {
        div { class: "ui-game-entry ui-pack-card",
            Card {
                title: name, href, media: icon,
                action: rsx! { Tag { label: "{status:?}", tone } },
                div { class: "ui-row ui-game-meta",
                    span { "Formats {formats}" }
                    span { "{size}" }
                    span { "{format_number(layers)} {unit}" }
                }
            }
        }
    }
}

/// A model preview with caller-owned viewer controls, category tags and
/// ordered (label, value) pairs. The viewer provides its own accessible name.
#[component]
pub fn ModelCard(
    name: String,
    media: Element,
    #[props(default)] tags: Vec<(String, TagTone)>,
    #[props(default)] stats: Vec<(String, String)>,
) -> Element {
    rsx! {
        div { class: "ui-model-card",
            Card { title: name, media,
                if !tags.is_empty() {
                    div { class: "ui-row",
                        for (label, tone) in tags {
                            Tag { label, tone }
                        }
                    }
                }
                if !stats.is_empty() {
                    dl { class: "ui-model-stats",
                        for (term, value) in stats {
                            div {
                                dt { class: "ui-caption", "{term}" }
                                dd { {format_number(value)} }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-player-head {
    display:inline-grid; flex:none; vertical-align:middle; inline-size:var(--head-size);
    block-size:var(--head-size); background:var(--raised); image-rendering:pixelated
}
.ui-player-head > * {grid-area:1/1; inline-size:100%; block-size:100%}
.ui-player-skin {
    /* Each 8 px face occupies one eighth of each axis. Hat first, base below it. */
    background-image:var(--head-skin),var(--head-skin); background-repeat:no-repeat;
    background-size:800% 800%; image-rendering:pixelated;
    background-position:calc(-5 * var(--head-size)) calc(-1 * var(--head-size)),
                        calc(-1 * var(--head-size)) calc(-1 * var(--head-size))
}
.ui-game-entry {container:game-entry / inline-size}
.ui-game-entry > .ui-card {
    grid-template-columns:4rem minmax(0,1fr); align-content:center; align-items:center;
    gap:var(--space-2) var(--space-4); block-size:100%
}
.ui-game-entry .ui-card-media {grid-row:1/3; inline-size:100%; margin:0; align-self:center}
.ui-server-sample,.ui-ping,.ui-game-meta,.ui-model-stats dd {
    font:var(--type-code); letter-spacing:var(--tracking-code); font-variant-numeric:tabular-nums
}
.ui-server-sample {gap:var(--space-4)}
.ui-server-detail {justify-content:space-between}
.ui-server-detail .ui-chat-text {padding-inline:var(--space-1)}
.ui-ping {display:inline-flex; align-items:center; gap:var(--space-2); white-space:nowrap; color:var(--muted)}
.ui-ping svg {flex:none; color:var(--success)}
.ui-ping:is([data-level="3"],[data-level="2"]) svg {color:var(--warning)}
.ui-ping:is([data-level="1"],[data-level="0"]) svg {color:var(--danger)}
.ui-game-meta {color:var(--muted); gap:var(--space-2) var(--space-4)}
.ui-model-card > .ui-card {block-size:100%}
.ui-model-card .ui-card-media {display:grid; place-items:center; aspect-ratio:8/5; min-block-size:min-content}
.ui-model-card .ui-card-media > canvas {inline-size:100%; block-size:100%}
.ui-model-stats {display:flex; flex-wrap:wrap; gap:var(--space-3) var(--space-6)}
.ui-model-card .ui-row + .ui-model-stats {margin-block-start:var(--space-4)}
.ui-model-stats dd {margin-block-start:var(--space-1)}
.ui-game-catalog {
    display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,30rem),1fr));
    gap:var(--space-4)
}
.ui-game-catalog .ui-preview-hover > .ui-game-entry > .ui-card {border-color:var(--card-edge-hover)}
.ui-game-catalog .ui-preview-focus .ui-stretched {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)
}
.ui-game-catalog .ui-preview-press > .ui-game-entry > .ui-card {border-color:var(--text)}
.ui-game-heads,.ui-game-signals {gap:var(--space-6)}
.ui-game-heads {align-items:end}
.ui-game-heads figure {text-align:center}
.ui-game-heads figcaption {margin-block-start:var(--space-2)}
@container game-entry (width < 32rem) {
    .ui-game-entry > .ui-card {grid-template-columns:3rem minmax(0,1fr); row-gap:var(--space-3)}
    .ui-game-entry .ui-card-media {grid-row:1}
    .ui-game-entry .ui-card-action {margin-inline-start:0}
    .ui-game-entry .ui-card-head + div {grid-column:1/-1}
}
@media (forced-colors:active) {
    .ui-ping rect[fill="currentColor"] {fill:CanvasText}
    .ui-ping rect[fill="var(--border)"] {fill:Canvas; stroke:GrayText; stroke-width:.5}
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
