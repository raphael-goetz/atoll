//! Presentational components for operational data. Values and intents belong to
//! the caller. Sorting, paging and chart inspection stay local to each view.

mod chart;
mod table;

#[cfg(feature = "gallery")]
mod gallery;

pub use chart::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use table::*;

use crate::{Glyph, Icon};
use dioxus::prelude::*;

/// Operational state. Each value has a word, a mark and a theme-independent tone.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Status {
    /// Operating normally.
    Healthy,
    /// An acknowledged write.
    Saved,
    /// Performance is impaired.
    Degraded,
    /// Last confirmed data while waiting for a refresh.
    Stale,
    /// Operation did not complete.
    Failed,
    /// Cannot proceed.
    Blocked,
    /// Initializing.
    Starting,
    /// Updating.
    Syncing,
    /// Disconnected.
    Offline,
    /// No state reported.
    Unknown,
}

impl Status {
    fn presentation(self) -> (&'static str, Glyph) {
        match self {
            Self::Healthy | Self::Saved => ("success", Glyph::Check),
            Self::Degraded | Self::Stale => ("warning", Glyph::Warning),
            Self::Failed | Self::Blocked => ("danger", Glyph::Close),
            Self::Starting | Self::Syncing => ("info", Glyph::Clock),
            Self::Offline | Self::Unknown => ("neutral", Glyph::Circle),
        }
    }
}

/// A passive status. Its owner decides when to announce a change.
#[component]
pub fn StatusPill(status: Status, label: Option<String>) -> Element {
    let (tone, glyph) = status.presentation();
    let label = label.unwrap_or_else(|| format!("{status:?}"));
    rsx! {
        span { class: "ui-status-pill", "data-tone": tone,
            Icon { glyph, size: 12 }
            "{label}"
        }
    }
}

/// Studio rarity swatches. Use a neutral badge for an unrecognized tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rarity {
    /// Standard item.
    Common,
    /// Uncommon item.
    Uncommon,
    /// Rare item.
    Rare,
    /// Epic item.
    Epic,
    /// Legendary item.
    Legendary,
    /// Mythic item.
    Mythic,
}

/// A named category or tier. A tier's color is always paired with an item mark.
#[component]
pub fn Badge(label: String, rarity: Option<Rarity>) -> Element {
    let tier = rarity.map(|value| format!("{value:?}").to_lowercase());
    rsx! {
        span { class: "ui-badge", "data-rarity": tier,
            if rarity.is_some() {
                Icon { glyph: Glyph::Box, size: 12 }
            }
            "{label}"
        }
    }
}

/// A section with independent heading, body and footer. Only use `href` for one
/// destination. Secondary actions stay above the stretched heading link.
#[component]
pub fn Card(
    title: String,
    #[props(default)] compact: bool,
    href: Option<String>,
    action: Option<Element>,
    footer: Option<Element>,
    last_updated: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        section { class: "ui-card", "data-compact": "{compact}", "data-linked": "{href.is_some()}",
            div { class: "ui-card-head",
                h3 { class: "ui-data-heading",
                    if let Some(href) = &href {
                        a { class: "ui-stretched", href: "{href}", "{title}" }
                    } else {
                        "{title}"
                    }
                }
                if let Some(time) = last_updated {
                    StatusPill { status: Status::Stale }
                    span { class: "ui-data-caption", "Last updated {time}" }
                }
                if let Some(action) = action {
                    div { class: "ui-card-action", {action} }
                }
            }
            div { {children} }
            if let Some(footer) = footer {
                footer { {footer} }
            }
        }
    }
}

/// The reason a collection has no visible content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmptyKind {
    /// First use, with creation or import when permitted.
    FirstUse,
    /// A filtered collection with no matches.
    NoMatches,
    /// Failed to fetch, usually retryable.
    Unavailable,
    /// Capability required.
    MissingAccess,
}

/// A region-local explanation with an optional permitted action.
#[component]
pub fn EmptyState(
    kind: EmptyKind,
    title: String,
    guidance: String,
    action: Option<Element>,
    #[props(default)] compact: bool,
) -> Element {
    let glyph = match kind {
        EmptyKind::FirstUse => Glyph::Plus,
        EmptyKind::NoMatches => Glyph::Search,
        EmptyKind::Unavailable => Glyph::Retry,
        EmptyKind::MissingAccess => Glyph::Lock,
    };
    rsx! {
        div { class: "ui-empty", "data-compact": "{compact}",
            Icon { glyph, size: 24 }
            h4 { class: "ui-data-heading", "{title}" }
            p { "{guidance}" }
            {action}
        }
    }
}

/// A decorative line placeholder. Set `aria-busy` on its containing region.
#[component]
pub fn Skeleton() -> Element {
    rsx! { span { class: "ui-skeleton", aria_hidden: "true" } }
}

pub(crate) const CSS: &str = r#"
.ui-card,.ui-data-table,.ui-stat,.ui-chart {
    min-inline-size:0; max-inline-size:100%; color:var(--text); background:var(--surface);
    border:1px solid var(--border); border-radius:var(--radius-panel); padding:var(--space-5);
    overflow-wrap:anywhere; display:grid; grid-template-columns:minmax(0,1fr);
    gap:var(--space-4); align-content:start;
}
.ui-card[data-compact=true],.ui-stat,.ui-chart {padding:var(--space-4)}
:is(.ui-card,.ui-stat)[data-linked=true] {
    position:relative; isolation:isolate; border-color:var(--edge);
    transition:background-color var(--motion-fast) var(--ease-exit);
}
.ui-stretched::after {content:""; position:absolute; inset:0; z-index:1; border-radius:var(--radius-panel)}
:is(.ui-card,.ui-stat):has(.ui-stretched:hover) {background:var(--raised); transition-timing-function:var(--ease-standard)}
:is(.ui-card,.ui-stat):has(.ui-stretched:active) {background:var(--selected)}
.ui-card[data-linked=true] :is(button,input,summary,select,textarea,a:not(.ui-stretched)),.ui-card-action {position:relative; z-index:2}
.ui-card-action {margin-inline-start:auto}
.ui-card-head,.ui-data-toolbar,.ui-chart-head,.ui-chart-legend,.ui-data-paging,.ui-stat-change {
    display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2)
}
:where(.ui-card-head,.ui-data-toolbar,.ui-chart-head,.ui-chart-legend,.ui-data-paging,.ui-stat-change) > * {max-inline-size:100%}
.ui-data-heading {margin:0; font:var(--type-subhead); letter-spacing:var(--tracking-subhead)}
.ui-data-caption,.ui-stat-change,.ui-sample-axis,.ui-chart-readout,.ui-data-table thead,.ui-data-paging,.ui-samples thead {
    color:var(--muted); font:var(--type-caption); letter-spacing:var(--tracking-caption); font-variant-numeric:tabular-nums
}
.ui-status-pill,.ui-badge {
    display:inline-flex; align-items:center; gap:var(--space-1h); max-inline-size:100%; inline-size:fit-content;
    font:var(--type-caption); letter-spacing:var(--tracking-caption); background:var(--raised); color:var(--text);
    padding:var(--space-half) var(--space-1h); min-block-size:var(--space-5); border-radius:var(--radius-sm);
    overflow-wrap:anywhere; vertical-align:middle
}
.ui-status-pill {
    min-block-size:var(--space-6); padding-inline:var(--space-2); border-radius:var(--radius-pill); color:var(--muted);
    overflow-wrap:normal; word-break:normal; min-inline-size:min-content
}
.ui-data-scroll .ui-status-pill {white-space:nowrap; min-inline-size:max-content}
.ui-status-pill[data-tone=success] {background:var(--success-soft); color:var(--success)}
.ui-status-pill[data-tone=warning] {background:var(--warning-soft); color:var(--warning)}
.ui-status-pill[data-tone=danger] {background:var(--danger-soft); color:var(--danger)}
.ui-status-pill[data-tone=info] {background:var(--info-soft); color:var(--info)}
.ui-badge[data-rarity=common] {color:var(--rarity-common)}
.ui-badge[data-rarity=uncommon] {color:var(--rarity-uncommon)}
.ui-badge[data-rarity=rare] {color:var(--rarity-rare)}
.ui-badge[data-rarity=epic] {color:var(--rarity-epic)}
.ui-badge[data-rarity=legendary] {color:var(--rarity-legendary)}
.ui-badge[data-rarity=mythic] {color:var(--rarity-mythic)}
.ui-empty {display:grid; justify-items:center; text-align:center; gap:var(--space-3); padding-block:var(--space-8)}
.ui-empty[data-compact=true] {padding:var(--space-4); justify-items:start; text-align:start}
.ui-empty > :is(svg,p) {color:var(--muted)}
.ui-empty p {max-inline-size:400px; margin:0}
.ui-skeleton {display:block; min-block-size:1em; background:var(--raised); border-radius:var(--radius-sm)}
.ui-data-examples {display:grid; min-inline-size:0; inline-size:100%; gap:var(--ui-gap,var(--space-4)); grid-template-columns:minmax(0,1fr)}
@media (width >= 768px) {
    .ui-data-examples {grid-template-columns:repeat(auto-fit,minmax(min(100%,16rem),1fr))}
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::ReadState;

    #[component]
    fn TableFixture() -> Element {
        let records = (0..27)
            .map(|index| TableRow {
                id: index.to_string(),
                label: format!("Group {index}"),
                href: format!("#group-{index}"),
                cells: vec![TableCell::Number(index.into(), index.to_string())],
                selected: index == 26,
                actions: vec![],
            })
            .collect();
        rsx! {
            DataTable {
                id: "sort-check", title: "Groups", primary: "Name",
                columns: vec![TableColumn { label: "Players".into(), numeric: true, secondary: true }],
                selection: TableSelection::Multiple,
                initial_sort: TableSort {column: 1, descending: true},
                rows: ReadState::Stale {data: records, last_updated: "16:00 UTC".into()},
                on_intent: |_| {},
            }
            DataTable {
                id: "busy-check", title: "Builds", primary: "Name", columns: vec![],
                rows: ReadState::Loading, on_intent: |_| {},
            }
        }
    }

    #[test]
    fn tables_keep_native_semantics_and_only_show_the_current_page() {
        let html = dioxus::ssr::render_element(rsx! { TableFixture {} });
        assert!(html.contains("<caption"));
        assert!(html.contains("Last updated 16:00 UTC"));
        assert!(html.contains("aria-sort=\"descending\""));
        assert!(html.contains("Select all Groups on this page"));
        assert!(html.contains("href=\"#group-26\""));
        assert!(!html.contains("href=\"#group-0\""));
        assert_eq!(html.matches("scope=\"row\"").count(), 25);
        assert!(html.contains("1–25 of 27"));
        assert!(html.contains("aria-busy=\"true\""));
        assert_eq!(html.matches("class=\"ui-skeleton\"").count(), 5);
        assert_eq!(
            html.matches("class=\"ui-skeleton\" aria-hidden=\"true\"")
                .count(),
            5
        );
    }

    #[test]
    fn chart_has_named_keyboard_inspection_and_a_matching_sample_table() {
        let html = dioxus::ssr::render_element(rsx! {
            Chart {
                title: "Lobby", period: "Last hour", unit: "players", time_zone: "UTC",
                timestamps: vec!["15:00".into(), "15:30".into(), "16:00".into()],
                series: vec![ChartSeries {
                    slot: SeriesSlot::Circle, name: "Online".into(),
                    values: vec![Some(0.0), None, Some(142.0)],
                }],
            }
        });
        assert!(html.contains("role=\"slider\""));
        assert!(html.contains("aria-valuetext=\"16:00 UTC · Online 142 players\""));
        assert!(html.contains("aria-valuemax=\"2\""));
        assert!(html.contains("View data"));
        assert!(html.contains("<td>0</td>"));
        assert!(html.contains("<td>No sample</td>"));
        assert!(html.contains("<td>142</td>"));
        assert!(html.contains("Time (UTC)"));
    }
}
