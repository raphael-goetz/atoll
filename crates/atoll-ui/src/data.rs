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
    pub(crate) fn presentation(self) -> (&'static str, Glyph) {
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
/// destination. Secondary actions stay above the stretched heading link. The
/// optional square `media` slot accepts an image with alt text or an SVG. Use
/// a [`crate::Tag`] in `tag` for an eyebrow above the title.
#[component]
pub fn Card(
    title: String,
    #[props(default)] compact: bool,
    href: Option<String>,
    media: Option<Element>,
    tag: Option<Element>,
    action: Option<Element>,
    footer: Option<Element>,
    last_updated: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        section { class: "ui-card", "data-compact": "{compact}", "data-linked": "{href.is_some()}",
            if let Some(media) = media {
                div { class: "ui-card-media", {media} }
            }
            div { class: "ui-card-head",
                if let Some(tag) = tag {
                    div { class: "ui-card-tag", {tag} }
                }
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

/// A region-local explanation with an optional permitted action. Set
/// `illustration` to replace the small state glyph with a decorative island.
#[component]
pub fn EmptyState(
    kind: EmptyKind,
    title: String,
    guidance: String,
    action: Option<Element>,
    #[props(default)] compact: bool,
    #[props(default)] illustration: bool,
) -> Element {
    let glyph = match kind {
        EmptyKind::FirstUse => Glyph::Plus,
        EmptyKind::NoMatches => Glyph::Search,
        EmptyKind::Unavailable => Glyph::Retry,
        EmptyKind::MissingAccess => Glyph::Lock,
    };
    rsx! {
        div { class: "ui-empty", "data-compact": "{compact}",
            if illustration {
                EmptyIsland {}
            } else {
                Icon { glyph, size: 24 }
            }
            h4 { class: "ui-data-heading", "{title}" }
            p { "{guidance}" }
            {action}
        }
    }
}

#[component]
fn EmptyIsland() -> Element {
    rsx! {
        svg { class: "ui-empty-island", "aria-hidden": "true", view_box: "0 0 32 20",
            width: "128", height: "80", shape_rendering: "crispEdges",
            rect { x: "22", y: "2", width: "5", height: "5", fill: "var(--art-sun)" }
            g { fill: "var(--art-haze)",
                rect { x: "3", y: "7", width: "5", height: "1" }
                rect { x: "5", y: "6", width: "2", height: "1" }
                rect { x: "24", y: "9", width: "6", height: "1" }
            }
            g { fill: "var(--art-water)",
                rect { x: "1", y: "15", width: "30", height: "1" }
                rect { x: "4", y: "16", width: "24", height: "1" }
                rect { x: "8", y: "18", width: "7", height: "1" }
                rect { x: "19", y: "18", width: "4", height: "1" }
            }
            g { fill: "var(--art-sand)",
                rect { x: "6", y: "14", width: "20", height: "2" }
                rect { x: "9", y: "12", width: "14", height: "2" }
            }
            g { fill: "var(--art-rock)",
                rect { x: "14", y: "9", width: "2", height: "4" }
                rect { x: "13", y: "5", width: "2", height: "5" }
            }
            g { fill: "var(--art-leaf)",
                rect { x: "9", y: "4", width: "10", height: "2" }
                rect { x: "8", y: "5", width: "3", height: "2" }
                rect { x: "17", y: "6", width: "3", height: "2" }
                rect { x: "11", y: "2", width: "2", height: "2" }
            }
            g { fill: "var(--art-mint)",
                rect { x: "14", y: "2", width: "3", height: "3" }
                rect { x: "16", y: "1", width: "3", height: "2" }
                rect { x: "10", y: "4", width: "3", height: "1" }
            }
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
.ui-card[data-linked] {
    --card-padding:var(--space-6);
    padding:var(--card-padding); border-radius:0; border-color:var(--card-edge,var(--border));
    background:var(--card,var(--surface)); transition:border-color var(--motion-base) var(--ease-standard)
}
.ui-card[data-compact=true] {--card-padding:var(--space-4)}
.ui-card[data-linked]:is(:hover,:focus-within),.ui-preview-hover > .ui-card[data-linked] {
    border-color:var(--card-edge-hover,var(--text)); background:var(--card,var(--surface))
}
.ui-card:has(.ui-stretched:active),.ui-preview-press > .ui-card[data-linked] {
    border-color:var(--text); background:var(--card,var(--surface))
}
.ui-card .ui-stretched {color:inherit; max-inline-size:100%}
.ui-card .ui-stretched::after {border-radius:0}
.ui-preview-focus > .ui-card .ui-stretched {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)
}
.ui-card-media {
    inline-size:calc(100% + 2 * var(--card-padding)); aspect-ratio:1; align-self:start;
    margin:calc(-1 * var(--card-padding)) calc(-1 * var(--card-padding)) 0;
    overflow:hidden; background:var(--canvas-band,var(--canvas))
}
.ui-card-media > :is(img,svg) {
    display:block; inline-size:100%; block-size:100%; object-fit:cover; image-rendering:pixelated
}
.ui-card-tag {flex-basis:100%}
.ui-card > footer {display:flex; align-items:center; flex-wrap:wrap; gap:var(--space-2)}
.ui-card > footer > * {max-inline-size:100%}
.ui-card-head .ui-data-heading,.ui-empty .ui-data-heading {
    font:400 1.875rem/1.05 var(--font-display,ui-monospace); letter-spacing:normal
}
.ui-card[data-compact=true] > .ui-card-head > .ui-data-heading,.ui-empty[data-compact=true] > .ui-data-heading {
    font-size:1.5rem
}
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
    font:400 .875rem/1.25 var(--font-pixel,ui-monospace); text-transform:uppercase;
    background:var(--raised); color:var(--text); border:var(--stroke-hairline) solid var(--border);
    padding:var(--space-half) var(--space-1h); min-block-size:var(--space-5);
    overflow-wrap:anywhere; vertical-align:middle
}
.ui-status-pill {
    min-block-size:var(--space-6); padding-inline:var(--space-2); color:var(--muted);
    overflow-wrap:normal; word-break:break-word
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
.ui-empty {
    display:grid; grid-template-columns:minmax(0,1fr); justify-items:center; text-align:center;
    gap:var(--space-3); padding-block:var(--space-8)
}
.ui-empty > * {max-inline-size:100%}
.ui-empty[data-compact=true] {padding:var(--space-4); justify-items:start; text-align:start}
.ui-empty > :is(svg,p) {color:var(--muted)}
.ui-empty p {max-inline-size:400px; margin:0}
.ui-empty-island {block-size:auto}
.ui-skeleton {
    display:block; min-block-size:1em; background:var(--raised); position:relative; overflow:hidden
}
.ui-skeleton::after {
    content:""; position:absolute; inset:0; background:linear-gradient(100deg, transparent 20%, var(--border), transparent 80%);
    animation:ui-skeleton-shimmer calc(6 * var(--motion-slow)) ease-in-out infinite
}
@keyframes ui-skeleton-shimmer {from {transform:translateX(-100%)} to {transform:translateX(100%)}}
@media (prefers-reduced-motion: reduce) {
    .ui-skeleton::after {animation:none; content:none}
}
.ui-stat {gap:var(--space-2); min-block-size:120px; align-content:space-between}
.ui-stat h3 {margin:0; color:var(--muted); font:var(--type-label); letter-spacing:var(--tracking-label)}
.ui-stat-reading {display:flex; min-inline-size:0; align-items:center; justify-content:space-between; gap:var(--space-2)}
.ui-stat-value {font:var(--type-metric); letter-spacing:var(--tracking-metric); font-variant-numeric:tabular-nums; min-inline-size:0}
.ui-stat-value span {font:var(--type-body); letter-spacing:var(--tracking-body); color:var(--muted)}
.ui-spark {flex:1 1 0; min-inline-size:0; max-inline-size:96px; container:ui-spark / inline-size}
.ui-spark svg {display:block; inline-size:100%; max-inline-size:100%; block-size:32px; padding-block:var(--space-half); overflow:visible; background:var(--surface)}
@container ui-spark (width < 96px) {.ui-spark svg {display:none}}
.ui-chart {margin:0; container:ui-chart / inline-size; font-variant-numeric:tabular-nums}
.ui-chart-grid,.ui-chart-legend,.ui-chart-data,.ui-plot,.ui-data-scroll {
    min-inline-size:0; inline-size:100%; max-inline-size:100%
}
.ui-chart-grid {display:grid; grid-template-columns:fit-content(28%) minmax(0,1fr); gap:var(--space-3); padding:var(--space-2)}
.ui-legend-item {display:inline-flex; gap:var(--space-1h); align-items:center; min-inline-size:0; max-inline-size:100%}
.ui-legend-item svg {flex:none}
.ui-chart [data-slot="1"] {--mark:var(--series-1)}
.ui-chart [data-slot="2"] {--mark:var(--series-2)}
.ui-chart [data-slot="3"] {--mark:var(--series-3)}
.ui-chart [data-slot="4"] {--mark:var(--series-4)}
.ui-chart [data-slot="5"] {--mark:var(--series-5)}
.ui-chart [data-slot="6"] {--mark:var(--series-6)}
.ui-plot {min-block-size:180px; block-size:clamp(180px,20cqi,232px); position:relative; cursor:crosshair; touch-action:pan-y}
.ui-plot-line,.ui-plot-zones,.ui-plot-svg {position:absolute; inset:0; inline-size:100%; max-inline-size:100%; block-size:100%; overflow:visible}
.ui-trend {fill:none; stroke:var(--mark,var(--series-1)); stroke-width:var(--chart-stroke); stroke-linecap:round; stroke-linejoin:round; vector-effect:non-scaling-stroke}
.ui-spark .ui-trend {stroke-width:var(--chart-spark)}
.ui-symbol {stroke:var(--mark); fill:var(--surface); stroke-width:2; stroke-linecap:round; stroke-linejoin:round}
.ui-plot-dot {position:absolute; width:10px; height:10px; transform:translate(-50%,-50%)}
.ui-plot-guide {position:absolute; inline-size:100%; border-block-start:1px dashed var(--border)}
.ui-sample-axis {display:flex; justify-content:space-between; gap:var(--space-2)}
.ui-y-axis {flex-direction:column; text-align:end; margin-block:calc(-1 * var(--space-2))}
.ui-x-axis {grid-column:2; direction:ltr}
@container ui-chart (width < 30rem) {
    .ui-x-axis span:nth-child(2):not(:last-child) {display:none}
    .ui-chart-legend {display:grid; grid-template-columns:repeat(2,minmax(0,1fr))}
}
@container ui-chart (width < 15.5rem) { .ui-chart-legend {grid-template-columns:minmax(0,1fr)} }
.ui-plot-zones {display:flex; direction:ltr}
.ui-plot-zones span {flex:2}
.ui-plot-zones span:is(:first-child,:last-child) {flex:1}
.ui-plot-cursor {position:absolute; inset-block:0; border-left:1px dashed var(--series-1); pointer-events:none}
.ui-chart-readout {background:var(--raised); border:1px solid var(--edge); padding:var(--space-2); border-radius:var(--radius-control); color:var(--text)}
.ui-chart-data summary,.ui-row-details summary {cursor:pointer; color:var(--accent); inline-size:fit-content; max-inline-size:100%; padding-block:var(--space-1h); font:var(--type-label); letter-spacing:var(--tracking-label)}
/* Keep the table's intrinsic width inside the keyboard-scrollable region,
   even when this region is nested in an open details element. */
.ui-data-scroll {contain:inline-size; max-block-size:54dvh; overflow:auto; overscroll-behavior-inline:contain; padding:var(--space-1); scroll-padding-block-start:calc(var(--space-12) + 1em)}
.ui-data-scroll table {inline-size:100%; min-inline-size:min-content; text-align:start; border-spacing:0; font-variant-numeric:tabular-nums}
.ui-data-scroll th,.ui-data-scroll td {text-align:start; padding-inline:var(--space-4); block-size:44px; border-block-end:1px solid var(--border)}
.ui-data-scroll thead th {position:sticky; inset-block-start:0; block-size:40px; background:var(--surface); z-index:var(--layer-sticky); font:inherit}
.ui-samples {white-space:nowrap}
.ui-samples caption {text-align:start; padding:var(--space-2); white-space:normal}
.ui-samples :is(th,td):not(:first-child),.ui-data-scroll [data-numeric=true] {text-align:end}
@media (forced-colors:active) {
    .ui-trend,.ui-symbol {stroke:CanvasText}
    .ui-symbol {fill:Canvas}
    .ui-plot-cursor {border-color:Highlight}
    .ui-skeleton {border:1px solid GrayText}
}
.ui-data-table {container:ui-records / inline-size; padding:var(--space-4); gap:var(--space-2)}
.ui-data-toolbar {min-block-size:var(--layout-toolbar)}
.ui-data-toolbar .ui-data-caption {margin-inline-end:auto}
.ui-data-table .ui-data-scroll :is(td,th) {padding-block:0; overflow-wrap:normal}
.ui-data-table tbody th > a {max-inline-size:100%}
.ui-data-table[data-compact=true] tbody :is(td,th) {block-size:var(--size-md)}
.ui-data-table tbody th {font:var(--type-label); letter-spacing:var(--tracking-label)}
.ui-data-table tbody tr:has(a):not([data-selected=true]):hover {background:var(--raised)}
.ui-data-table tbody tr[data-selected=true] {background:var(--selected)}
.ui-data-table tbody tr {transition:background-color var(--motion-fast) var(--ease-exit)}
.ui-data-table tbody tr:hover {transition-timing-function:var(--ease-standard)}
.ui-data-table .ui-sort {
    display:inline-flex; align-items:center; gap:var(--space-1); font:inherit; letter-spacing:inherit;
    text-align:inherit; text-decoration:underline; text-decoration-style:dotted; text-underline-offset:3px
}
.ui-data-table .ui-sort:hover {color:var(--accent); background:var(--raised)}
.ui-data-table .ui-sort:active {background:var(--selected)}
.ui-data-table :is(.ui-row-selector,.ui-row-action) {inline-size:1%; text-align:center}
/* Keep the native input as the whole hit target. Only its centered mark is 16px. */
.ui-row-selector input {
    appearance:none; display:inline-grid; place-items:center; vertical-align:middle;
    inline-size:var(--ui-target); block-size:var(--ui-target); margin:0; padding:0;
    background:transparent; border:0; cursor:pointer; accent-color:var(--accent);
    --selector-ink:var(--canvas);
}
.ui-row-selector input::before,.ui-row-selector input::after {grid-area:1/1}
.ui-row-selector input::before {
    content:""; inline-size:var(--space-4); block-size:var(--space-4); background:var(--canvas);
    border:var(--stroke-hairline) solid var(--edge); border-radius:var(--radius-sm);
    transition:border-color var(--motion-fast) var(--ease-exit);
}
.ui-row-selector input:enabled:is(:hover,:checked,[data-mixed=true])::before {
    border-color:var(--accent); transition-timing-function:var(--ease-standard)
}
.ui-row-selector input[type=checkbox]:is(:checked,[data-mixed=true])::before {background:var(--accent)}
.ui-row-selector input[type=checkbox]:checked::after {
    content:""; inline-size:10px; block-size:var(--space-1h); transform:translateY(-1px) rotate(-45deg);
    border-left:var(--space-half) solid var(--selector-ink); border-bottom:var(--space-half) solid var(--selector-ink)
}
.ui-row-selector input[data-mixed=true]:not(:checked)::after {
    content:""; inline-size:var(--space-2); block-size:var(--space-half); background:var(--selector-ink)
}
.ui-row-selector input[type=radio]::before {border-radius:50%}
.ui-row-selector input[type=radio]:checked::after {
    content:""; inline-size:var(--space-2); block-size:var(--space-2); border-radius:50%; background:var(--accent)
}
.ui-row-selector input:disabled {cursor:default}
.ui-row-selector input:disabled::before {border-color:var(--border)}
.ui-row-selector input:focus-visible {outline:none}
.ui-row-selector input:focus-visible::before {outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)}
@supports not ((position-area:bottom) and (anchor-scope:--ui-tip)) {
    .ui-row-action .ui-btn[data-square]::after {inset-inline-end:0}
}
.ui-row-menu:not([hidden]) {display:grid; min-inline-size:min(10rem,52cqi); gap:var(--space-2); padding:var(--space-2); background:var(--surface); border-radius:var(--radius-control)}
.ui-data-paging {justify-content:flex-end; padding:var(--space-1)}
.ui-data-paging span {margin-inline-end:auto}
.ui-data-paging button {padding-inline:var(--space-3); background:var(--surface); color:var(--text); border:1px solid var(--edge)}
.ui-data-paging button:hover {background:var(--raised); border-color:var(--accent)}
.ui-data-paging button:active {background:var(--selected)}
.ui-data-paging button[aria-disabled=true] {cursor:default; color:var(--muted); background:var(--canvas); border-color:var(--border)}
.ui-row-details {display:none}
.ui-row-details dl {display:grid; gap:var(--space-1); padding-block-end:var(--space-2)}
.ui-row-details dt {color:var(--muted); font:var(--type-caption); letter-spacing:var(--tracking-caption)}
.ui-row-details dd {font:var(--type-body); letter-spacing:var(--tracking-body)}
@container ui-records (width < 768px) {
    .ui-data-table [data-secondary=true] {display:none}
    .ui-row-details {display:block; margin-block:var(--space-1)}
    .ui-data-table .ui-data-scroll :is(td,th) {padding-inline:var(--space-2)}
}
@container ui-records (width < 400px) {
    .ui-data-table .ui-data-scroll :is(td,th) {padding-inline:var(--space-1)}
    .ui-data-table .ui-status-pill {gap:var(--space-1)}
}
@media (pointer:coarse) {
    .ui-data-table .ui-data-scroll :is(td,th) {block-size:calc(var(--size-lg) + var(--space-2))}
}
@media (forced-colors:active) {
    .ui-data-table [data-selected=true] {outline:1px solid Highlight; outline-offset:-1px}
    .ui-row-selector input {
        --edge:ButtonText; --canvas:Canvas; --accent:Highlight; --selector-ink:HighlightText;
        --border:GrayText; --focus:Highlight
    }
    .ui-row-selector input::before,.ui-row-selector input::after {forced-color-adjust:none}
    .ui-data-paging button[aria-disabled=true] {color:GrayText}
}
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
