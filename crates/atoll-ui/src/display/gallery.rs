use super::*;
use crate::{
    Badge, Button, ButtonVariant, Card, EmptyKind, EmptyState, Rarity, Skeleton, Status, StatusPill,
};

/// Static examples for the light and dark gallery documents.
#[component]
pub fn DisplayGallery() -> Element {
    rsx! {
        div { class: "ui-stack ui-display-gallery",
            div { class: "ui-display-feature",
                Card {
                    title: "Beacon Point", href: "#display-map", media: rsx! { Beacon {} },
                    tag: rsx! { Tag { label: "Lobby map", tone: TagTone::Green } },
                    footer: rsx! {
                        Button { label: "Open map", variant: ButtonVariant::Primary, on_press: |_| {} }
                        Button { label: "Revisions", on_press: |_| {} }
                    },
                    "Players arrive on the western shore, a short walk from the tower."
                }
                div { class: "ui-stack", id: "display-map",
                    Card { title: "Preview server", action: rsx! { StatusPill { status: Status::Healthy } },
                        div { class: "ui-stack",
                            KeyValue { items: vec![
                                ("Revision".into(), "v18".into()),
                                ("Spawn".into(), "48, 72, −16".into()),
                                ("Game mode".into(), "Adventure".into())
                            ] }
                            Meter { label: "Occupied slots", value: 42.0, max: 64.0, unit: "players" }
                            div { class: "ui-row",
                                AvatarGroup { label: "Builders",
                                    Avatar { name: "Reef Scout", src: HEAD, status: Status::Healthy }
                                    Avatar { name: "Dune Guide", status: Status::Offline }
                                    Avatar { name: "Bay Watch", status: Status::Starting }
                                }
                                Divider { vertical: true, decorative: true }
                                span { "3 builders" }
                            }
                            Divider {}
                            div { class: "ui-row",
                                "Find a map" Kbd { label: "Ctrl" } "+" Kbd { label: "K" }
                            }
                        }
                    }
                    Card { title: "Tile build", compact: true,
                        div { class: "ui-stack",
                            Progress { label: "Render coast", value: 13.0, max: 20.0, variant: ProgressVariant::Pixel }
                            Progress { label: "Upload tiles", value: 35.0 }
                        }
                    }
                }
            }
            h3 { "Linked cards" }
            div { class: "ui-display-grid",
                for (preview, caption) in [
                    ("", "Default"), ("ui-preview-hover", "Hover"),
                    ("ui-preview-focus", "Keyboard focus"), ("ui-preview-press", "Pressed")
                ] {
                    div { class: "{preview}",
                        Card { compact: true, title: "Beacon Point", href: "#display-map", "{caption}" }
                    }
                }
            }
            h3 { "Tags, badges and status" }
            for size in [TagSize::Small, TagSize::Medium] {
                div { class: "ui-row",
                    for (tone, label) in [
                        (TagTone::Neutral, "Draft"), (TagTone::Red, "Arena"), (TagTone::Blue, "Maps"),
                        (TagTone::Yellow, "Events"), (TagTone::Green, "Lobby"), (TagTone::Pink, "Items"),
                        (TagTone::Amber, "Survival")
                    ] {
                        Tag { label, tone, size }
                    }
                }
            }
            div { class: "ui-row",
                Badge { label: "Unranked" }
                for rarity in [Rarity::Common, Rarity::Uncommon, Rarity::Rare, Rarity::Epic, Rarity::Legendary, Rarity::Mythic] {
                    Badge { label: "{rarity:?}", rarity }
                }
            }
            div { class: "ui-row",
                for status in [
                    Status::Healthy, Status::Saved, Status::Degraded, Status::Stale, Status::Failed,
                    Status::Blocked, Status::Starting, Status::Syncing, Status::Offline, Status::Unknown
                ] {
                    StatusPill { status }
                }
            }
            h3 { "Player heads and initials" }
            div { class: "ui-row",
                for size in [AvatarSize::Small, AvatarSize::Medium, AvatarSize::Large] {
                    Avatar { name: "Reef Scout", src: HEAD, size }
                    Avatar { name: "Tide Pilot", size }
                }
                Divider { vertical: true }
                Avatar { name: "Reef Scout", src: HEAD, decorative: true, status: Status::Healthy }
                "Reef Scout"
            }
            AvatarGroup { label: "Preview team",
                Avatar { name: "Reef Scout", src: HEAD, status: Status::Healthy }
                Avatar { name: "Tide Pilot", status: Status::Degraded }
                Avatar { name: "Foam Rider", status: Status::Failed }
                Avatar { name: "Cave Scout", status: Status::Syncing }
                Avatar { name: "Sea Guide", status: Status::Unknown }
            }
            h3 { "Alerts and banners" }
            div { class: "ui-display-grid",
                Alert { title: "Preview ready", body: "Only builders can join this map.", on_dismiss: |_| {} }
                div { class: "ui-preview-hover",
                    Alert { tone: AlertTone::Success, title: "Spawn saved", body: "New players will start at the pier.", on_dismiss: |_| {} }
                }
                div { class: "ui-preview-focus",
                    Alert { tone: AlertTone::Warning, title: "Two slots left", body: "Check capacity before inviting a group.", on_dismiss: |_| {} }
                }
                div { class: "ui-preview-press",
                    Alert { tone: AlertTone::Danger, title: "Upload failed", body: "Your local changes are safe.",
                        actions: rsx! { Button { label: "Retry", on_press: |_| {} } }, on_dismiss: |_| {} }
                }
            }
            Banner { title: "Builder access", body: "Ask an owner for permission to publish.",
                actions: rsx! { Button { label: "Publish", disabled: true, on_press: |_| {} } } }
            Banner { tone: AlertTone::Success, title: "Map published", body: "New servers will use revision 18.", on_dismiss: |_| {} }
            Banner { tone: AlertTone::Warning, title: "Restart scheduled", body: "The lobby will close in five minutes.",
                actions: rsx! { a { href: "#display-map", "Review lobby" } }, on_dismiss: |_| {} }
            Banner { tone: AlertTone::Danger, title: "Server offline", body: "Players are waiting in the queue.",
                actions: rsx! { Button { label: "Start server", pending: "Starting server", on_press: |_| {} } } }
            h3 { "Loading and empty states" }
            div { class: "ui-display-grid",
                Card { title: "World preview",
                    div { class: "ui-stack",
                        Spinner { label: "Preparing preview" }
                        div { class: "ui-stack", role: "region", aria_label: "Preview details", aria_busy: "true",
                            Skeleton {} Skeleton {} Skeleton {}
                        }
                    }
                }
                Card { title: "Build queue",
                    div { class: "ui-stack",
                        Progress { label: "Prepare" }
                        Progress { label: "Check packs", variant: ProgressVariant::Pixel }
                        Progress { label: "Transfer", value: 0.0 }
                        Progress { label: "Index", value: 100.0, variant: ProgressVariant::Pixel }
                    }
                }
                Card { title: "Worker pool", last_updated: "08:40 UTC",
                    div { class: "ui-stack",
                        Meter { label: "Memory", value: 5.5, max: 8.0, unit: "GiB" }
                        Meter { label: "Disk usage" }
                    }
                }
            }
            div { class: "ui-display-grid",
                EmptyState { kind: EmptyKind::FirstUse, illustration: true, title: "No worlds yet",
                    guidance: "Import a map to set the lobby spawn.",
                    action: rsx! { Button { label: "Import map", variant: ButtonVariant::Primary, on_press: |_| {} } } }
                EmptyState { kind: EmptyKind::NoMatches, compact: true, title: "No matching maps",
                    guidance: "Try a different region.", action: rsx! { Button { label: "Clear filters", on_press: |_| {} } } }
                EmptyState { kind: EmptyKind::Unavailable, compact: true, title: "Maps unavailable",
                    guidance: "Check your connection.", action: rsx! { Button { label: "Retry", on_press: |_| {} } } }
                EmptyState { kind: EmptyKind::MissingAccess, compact: true, title: "Private maps",
                    guidance: "Ask an owner for map access." }
            }
        }
    }
}

// Original eight-pixel diving helmet for the offline image and alt-text examples.
const HEAD: &str = concat!(
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'%3E",
    "%3Cpath fill='%23164755' d='M0 0h8v8H0z'/%3E",
    "%3Cpath fill='%2332bdad' d='M1 0h6v1h1v5H0V1h1z'/%3E",
    "%3Cpath fill='%23ffcb76' d='M1 2h6v4H1zM3 6h2v1H3z'/%3E",
    "%3Cpath fill='%23112136' d='M1 3h6v2H1zM2 7h4v1H2z'/%3E",
    "%3Cpath fill='%23d1fff6' d='M2 3h1v1H2zM5 3h1v1H5zM1 0h2v1H1z'/%3E%3C/svg%3E"
);

#[component]
fn Beacon() -> Element {
    rsx! {
        svg { view_box: "0 0 32 32", shape_rendering: "crispEdges", role: "img", "aria-label": "A lighthouse on a rocky shore at sunset",
            path { fill: "var(--art-dusk)", d: "M0 0h32v32H0z" }
            path { fill: "var(--art-haze)", d: "M0 8h6V7h5v2h8v1h13v13H0z" }
            path { fill: "var(--art-cloud)", d: "M0 5h4V4h3v1h2v1H0zM22 8h3V7h4v1h3v1H22zM16 3h1v1h-1zM28 2h1v1h-1z" }
            path { fill: "var(--art-glow)", d: "M0 15h8v-1h9v2h8v-1h7v7H0z" }
            path { fill: "var(--art-sun)", d: "M6 12h5v1h1v1h1v5H4v-5h1v-1h1z" }
            path { fill: "var(--art-sea)", d: "M0 19h32v13H0z" }
            path { fill: "var(--art-water)", d: "M0 19h32v1H0zM1 22h9v1H1zM0 27h6v1H0zM12 26h8v1h-8zM6 30h8v1H6z" }
            path { fill: "var(--art-sand)", d: "M4 19h9v1H4zM5 21h7v1H5zM7 23h3v1H7zM5 25h5v1H5zM7 28h2v1H7z" }
            path { fill: "var(--art-depth)", d: "M10 24h3v-3h3v-3h7v1h4v-2h5v10h-5v-2h-7v1h-3v-1h-7z" }
            path { fill: "var(--art-rock)", d: "M13 21h3v-2h10v2h-5v2h-6v1h-2zM28 21h4v3h-2v-1h-2z" }
            path { fill: "var(--art-leaf)", d: "M14 20h2v-2h8v1h3v-2h5v3h-6v1H14z" }
            path { fill: "var(--art-foam)", d: "M19 10h4v5h1v4h-6v-4h1z" }
            path { fill: "var(--art-glow)", d: "M19 12h4v2h-4zM18 16h6v2h-6z" }
            path { fill: "var(--art-basalt)", d: "M18 9h6v2h-6zM19 9V6h-1V5h2V4h2v1h2v1h-1v3zM20 17h1v2h-1z" }
            path { fill: "var(--art-sun)", d: "M20 7h2v2h-2zM14 7h4v1h-4zM24 7h3v1h-3z" }
            path { fill: "var(--art-pine)", d: "M27 17v-2h1v-2h1v-2h1v2h1v2h1v3h-5z" }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-display-feature,.ui-display-grid {
    display:grid; gap:var(--space-4); align-items:start;
    grid-template-columns:repeat(auto-fit,minmax(min(100%,16rem),1fr))
}
.ui-display-feature {grid-template-columns:repeat(auto-fit,minmax(min(100%,20rem),1fr))}
.ui-display-gallery > h3 {margin-block-start:var(--space-4)}
"#;
