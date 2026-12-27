use dioxus::prelude::*;

use super::number::{compact_number, format_number, with_separator as format_count};
use crate::{Glyph, Icon};

/// An unsigned count that steps up once on first intersection. Use an empty
/// `separator` for ungrouped digits. SSR, assistive technology and users who
/// prefer reduced motion get the final value immediately.
#[component]
pub fn AnimatedCounter(
    value: u64,
    #[props(default = ",".to_owned())] separator: String,
) -> Element {
    let mut revealed = use_signal(|| false);
    let mut playing = use_signal(|| None);
    let formatted = format_count(value, &separator);
    rsx! {
        span {
            class: "ui-counter",
            onvisible: move |event| {
                if *revealed.peek() || !matches!(event.is_intersecting(), Ok(true)) {
                    return;
                }
                revealed.set(true);
                if value > 0 {
                    playing.set(Some(value));
                    // Retire the frames even when motion is disabled and the
                    // browser never dispatches an animationend event.
                    #[cfg(target_arch = "wasm32")]
                    spawn(async move {
                        gloo_timers::future::TimeoutFuture::new(300).await;
                        playing.set(None);
                    });
                }
            },
            span { class: "ui-counter-track",
                "{formatted}"
                if playing() == Some(value) {
                    span { class: "ui-counter-steps", aria_hidden: "true",
                        for step in (0..12u128).rev() {
                            span { key: "{step}", {format_count((u128::from(value) * step / 12) as u64, &separator)} }
                        }
                    }
                }
            }
        }
    }
}

/// A metric is either a confirmed, formatted reading or explicitly unavailable.
#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    /// A value, a unit, a signed comparison with a named
    /// interval, and equally spaced samples (missing samples leave gaps).
    Available {
        /// Display value, without the unit. Plain numbers receive grouping.
        value: String,
        /// Unit, or an empty string for a count with a self-explanatory name.
        unit: String,
        /// For example, “+12.4% vs 24 hours ago”.
        comparison: String,
        /// Oldest first. Pass an empty list to omit the sparkline.
        samples: Vec<Option<f64>>,
    },
    /// Keep a missing metric distinct from a measured zero.
    Unavailable {
        /// Last confirmed time with its time zone.
        last_updated: String,
    },
}

fn metric_value(value: &str, animate: bool) -> Element {
    if animate
        && let Ok(count) = value.parse::<u64>()
        && count.to_string() == value
    {
        return rsx! { AnimatedCounter { value: count } };
    }
    rsx! { {format_number(value)} }
}

fn trend(comparison: &str) -> Element {
    let (direction, icon) = match comparison.chars().next() {
        Some('+') => ("up", Some(Glyph::ArrowUp)),
        Some('-' | '−') => ("down", Some(Glyph::ArrowDown)),
        _ => ("flat", None),
    };
    rsx! {
        div { class: "ui-stat-change", "data-trend": direction,
            if let Some(glyph) = icon {
                Icon { glyph }
            }
            "{comparison}"
        }
    }
}

/// A compact live metric. The comparison and sparkline share the same interval.
/// Opt in to `animate` for plain, unsigned counts. Grouping preserves decimal
/// precision and leaves compound readings such as versions and durations alone.
#[component]
pub fn StatTile(
    label: String,
    reading: Reading,
    href: Option<String>,
    #[props(default)] animate: bool,
) -> Element {
    rsx! {
        section { class: "ui-stat", "data-linked": "{href.is_some()}",
            h3 {
                if let Some(href) = &href {
                    a { class: "ui-stretched", href: "{href}", "{label}" }
                } else {
                    "{label}"
                }
            }
            {match reading {
                Reading::Available { value, unit, comparison, samples } => rsx! {
                    div { class: "ui-stat-reading",
                        div { class: "ui-stat-value",
                            {metric_value(&value, animate)}
                            if !unit.is_empty() {
                                span { class: "ui-stat-unit", " {unit}" }
                            }
                        }
                        if !samples.is_empty() {
                            Sparkline { samples }
                        }
                    }
                    {trend(&comparison)}
                },
                Reading::Unavailable { last_updated } => rsx! {
                    div { class: "ui-stat-value", "Unavailable" }
                    div { class: "ui-data-caption", "Last updated {last_updated}" }
                },
            }}
        }
    }
}

/// A persistent slot assigned by series identity, never by display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesSlot {
    /// Solid line, circle. Use for a single quantity.
    Circle = 1,
    /// 6–3 dash.
    Square,
    /// 2–3 dot.
    Triangle,
    /// 10–3 dash.
    Diamond,
    /// 6–2–2–2 dash.
    Cross,
    /// 10–3–2–3 dash.
    Plus,
}

impl SeriesSlot {
    fn dash(self) -> &'static str {
        match self {
            Self::Circle => "none",
            Self::Square => "6 3",
            Self::Triangle => "2 3",
            Self::Diamond => "10 3",
            Self::Cross => "6 2 2 2",
            Self::Plus => "10 3 2 3",
        }
    }

    fn marker(self) -> &'static str {
        match self {
            Self::Circle => "M5 2a3 3 0 1 1 0 6a3 3 0 1 1 0-6",
            Self::Square => "M2 2h6v6H2Z",
            Self::Triangle => "M5 1L9 8H1Z",
            Self::Diamond => "M5 1L9 5L5 9L1 5Z",
            Self::Cross => "M2 2L8 8M2 8L8 2",
            Self::Plus => "M5 1V9M1 5H9",
        }
    }
}

/// A chart series sharing the plot's timestamp axis.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSeries {
    /// Stable marker and dash assigned by the caller.
    pub slot: SeriesSlot,
    /// Unique series name.
    pub name: String,
    /// One value per timestamp, with explicit gaps.
    pub values: Vec<Option<f64>>,
}

/// Marks used by [Chart] and [Sparkline].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartKind {
    /// Connect adjacent readings, leaving gaps for missing samples.
    #[default]
    Line,
    /// Group square bars by timestamp, starting each bar at zero.
    Bar,
}

impl ChartKind {
    fn center(self, index: usize, count: usize) -> f64 {
        match self {
            Self::Line => x(index, count),
            Self::Bar => (index as f64 + 0.5) * 100.0 / count as f64,
        }
    }
}

fn sample(values: &[Option<f64>], index: usize) -> Option<f64> {
    values
        .get(index)
        .copied()
        .flatten()
        .filter(|x| x.is_finite())
}

fn display(value: Option<f64>) -> String {
    value.map_or_else(|| "No sample".into(), format_number)
}

#[derive(Clone, Copy)]
struct Domain {
    low: f64,
    high: f64,
}

impl Domain {
    fn from_values(values: impl Iterator<Item = f64>, include_zero: bool) -> Self {
        let mut low = if include_zero { 0.0 } else { f64::INFINITY };
        let mut high = if include_zero { 0.0 } else { f64::NEG_INFINITY };
        for value in values.filter(|value| value.is_finite()) {
            low = low.min(value);
            high = high.max(value);
        }
        if !low.is_finite() {
            return Self {
                low: 0.0,
                high: 1.0,
            };
        }
        if low == high {
            let margin = (low.abs() * 0.05).max(1.0);
            low = (low - margin).max(f64::MIN);
            high = (high + margin).min(f64::MAX);
        }
        Self { low, high }
    }

    fn y(self, value: f64) -> f64 {
        let span = self.high - self.low;
        if span.is_finite() {
            (self.high - value) / span * 100.0
        } else {
            // Finite endpoints of opposite signs can overflow on subtraction.
            (self.high / 2.0 - value / 2.0) / (self.high / 2.0 - self.low / 2.0) * 100.0
        }
    }

    // M starts a new subpath after every gap. The square cap on the
    // zero-length segment keeps an isolated reading visible.
    fn path(self, values: &[Option<f64>], count: usize) -> String {
        let mut path = String::new();
        let mut gap = true;
        for i in 0..count {
            let Some(value) = sample(values, i) else {
                gap = true;
                continue;
            };
            let command = if gap { 'M' } else { 'L' };
            path.push_str(&format!("{command}{:.3} {:.3}", x(i, count), self.y(value)));
            if gap {
                path.push_str("h0");
            }
            gap = false;
        }
        path
    }
}

fn x(index: usize, count: usize) -> f64 {
    if count <= 1 {
        50.0
    } else {
        index as f64 * 100.0 / (count - 1) as f64
    }
}

// The inner 80% of a time slot holds the series in legend order. Even a
// missing sample reserves its space, so adjacent bars never shift sideways.
fn bar_center(index: usize, count: usize, series: usize, total: usize) -> f64 {
    let width = 80.0 / count as f64;
    ChartKind::Bar.center(index, count) + width * ((series as f64 + 0.5) / total as f64 - 0.5)
}

fn bars(
    values: &[Option<f64>],
    domain: Domain,
    count: usize,
    series: usize,
    total: usize,
) -> Element {
    let zero = domain.y(0.0);
    let width = 72.0 / count.max(1) as f64 / total as f64;
    rsx! {
        for i in 0..count {
            if let Some(point) = sample(values, i) {
                rect {
                    key: "{i}", class: "ui-plot-bar",
                    x: "{bar_center(i, count, series, total) - width / 2.0}",
                    y: "{domain.y(point).min(zero)}", width: "{width}",
                    height: "{(domain.y(point) - zero).abs()}",
                }
            }
        }
    }
}

/// A small single-series plot. Missing or unchanged samples draw no trend.
#[component]
pub fn Sparkline(
    samples: Vec<Option<f64>>,
    #[props(default)] kind: ChartKind,
    #[props(default = SeriesSlot::Circle)] slot: SeriesSlot,
) -> Element {
    let mut readings = samples.iter().flatten().filter(|value| value.is_finite());
    let Some(first) = readings.next() else {
        return rsx! {};
    };
    if !readings.any(|value| value != first) {
        return rsx! {};
    }
    let domain = Domain::from_values(samples.iter().flatten().copied(), kind == ChartKind::Bar);
    let values = (0..samples.len())
        .map(|i| display(sample(&samples, i)))
        .collect::<Vec<_>>()
        .join(", ");
    let summary = format!("Trend, oldest first. {values}");
    rsx! {
        span { class: "ui-spark", role: "img", aria_label: summary, "data-slot": "{slot as u8}",
            svg { "aria-hidden": "true", width: "100%", height: "32", view_box: "0 0 100 100", preserve_aspect_ratio: "none",
                if kind == ChartKind::Bar {
                    {bars(&samples, domain, samples.len(), 0, 1)}
                } else {
                    path { class: "ui-trend", d: domain.path(&samples, samples.len()) }
                }
            }
        }
    }
}

/// A line or grouped bar chart of equally spaced samples. Supply unique, human-readable
/// timestamps, including the day when the range crosses midnight. A longer
/// series list is split into labeled plots of at most six. Set `initial_sample`
/// to open the readout at an existing timestamp on first mount.
#[component]
pub fn Chart(
    title: String,
    period: String,
    unit: String,
    time_zone: String,
    timestamps: Vec<String>,
    series: Vec<ChartSeries>,
    #[props(default)] show_data: bool,
    initial_sample: Option<String>,
    #[props(default)] kind: ChartKind,
) -> Element {
    if timestamps.is_empty() || series.is_empty() {
        return rsx! { section { class: "ui-chart", h3 { class: "ui-data-heading", "{title}" } "No samples" } };
    }
    let panels = series.len().div_ceil(6);
    rsx! {
        for (i, group) in series.chunks(6).enumerate() {
            Plot {
                key: "{i}",
                title: if panels > 1 { format!("{title} · {} of {panels}", i + 1) } else { title.clone() },
                period: period.clone(),
                unit: unit.clone(),
                time_zone: time_zone.clone(),
                timestamps: timestamps.clone(),
                series: group.to_vec(),
                kind,
                show_data,
                initial_sample: initial_sample.clone(),
            }
        }
    }
}

fn readout(series: &[ChartSeries], index: usize, unit: &str) -> String {
    series
        .iter()
        .map(|line| {
            let value = sample(&line.values, index);
            let suffix = if value.is_some() { unit } else { "" };
            format!("{} {} {suffix}", line.name, display(value))
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[component]
fn Plot(
    title: String,
    period: String,
    unit: String,
    time_zone: String,
    timestamps: Vec<String>,
    series: Vec<ChartSeries>,
    kind: ChartKind,
    show_data: bool,
    initial_sample: Option<String>,
) -> Element {
    let count = timestamps.len();
    let last = count - 1;
    let domain = Domain::from_values(
        series
            .iter()
            .flat_map(|line| line.values.iter().take(count).flatten().copied()),
        true,
    );
    let mut selected = use_signal(|| initial_sample.filter(|time| timestamps.contains(time)));
    let mut visible = use_signal(|| selected.peek().is_some());
    let mut focused = use_signal(|| false);
    let index = timestamps
        .iter()
        .position(|time| selected.read().as_ref() == Some(time))
        .unwrap_or(last);
    let value = readout(&series, index, &unit);
    let timestamp = timestamps[index].clone();
    let position = kind.center(index, count);
    let marker_x = |i, n| match kind {
        ChartKind::Bar => bar_center(i, count, n, series.len()),
        ChartKind::Line => x(i, count),
    };
    let show_marker = |i| {
        let regular = match kind {
            ChartKind::Line => i % count.div_ceil(24) == 0 || i == last,
            ChartKind::Bar => series.len() > 1 && count <= 24 / series.len(),
        };
        regular || (visible() && i == index)
    };
    let tick_width = match kind {
        ChartKind::Line => "auto".into(),
        ChartKind::Bar => format!("{}%", 100.0 / count as f64),
    };
    let keyboard_times = timestamps.clone();
    let focus_time = timestamp.clone();

    rsx! {
        figure { class: "ui-chart", aria_label: "{title}", "data-kind": (kind == ChartKind::Bar).then_some("bar"),
            figcaption { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
                span { class: "ui-data-caption", "{period} · {unit} · {time_zone}" }
            }
            div { class: "ui-chart-legend",
                for line in &series {
                    span { key: "{line.name}", class: "ui-legend-item", "data-slot": "{line.slot as u8}",
                        svg { "aria-hidden": "true", width: "32", height: "12", view_box: "0 0 32 12",
                            if kind == ChartKind::Bar {
                                rect { class: "ui-plot-bar", x: "0", y: "2", width: "12", height: "8" }
                            } else {
                                path { class: "ui-trend", d: "M0 6H32", stroke_dasharray: line.slot.dash() }
                            }
                            path { class: "ui-symbol",
                                transform: if kind == ChartKind::Bar { "translate(18 1)" } else { "translate(11 1)" },
                                d: line.slot.marker() }
                        }
                        span { "{line.name}" }
                    }
                }
            }
            div { class: "ui-chart-grid",
                div { class: "ui-sample-axis ui-y-axis", aria_hidden: "true",
                    span { {compact_number(domain.high)} }
                    span { {compact_number(domain.low)} }
                }
                div {
                    class: "ui-plot",
                    role: "slider", tabindex: "0",
                    aria_label: "{title} by time in {time_zone}",
                    aria_valuemin: "0", aria_valuemax: "{last}", aria_valuenow: "{index}",
                    aria_valuetext: "{timestamp} {time_zone} · {value}",
                    onfocus: move |_| {
                        selected.set(Some(focus_time.clone()));
                        focused.set(true);
                        visible.set(true);
                    },
                    onblur: move |_| { focused.set(false); visible.set(false); },
                    onpointerleave: move |_| if !focused() { visible.set(false); },
                    onkeydown: move |event| {
                        if !event.default_action_enabled() || event.is_composing() || !event.modifiers().is_empty() { return; }
                        let next = match event.key() {
                            Key::ArrowLeft | Key::ArrowDown => index.saturating_sub(1),
                            Key::ArrowRight | Key::ArrowUp => (index + 1).min(last),
                            Key::Home => 0,
                            Key::End => last,
                            Key::Escape if visible() => {
                                event.prevent_default();
                                event.stop_propagation();
                                visible.set(false);
                                return;
                            }
                            _ => return,
                        };
                        event.prevent_default();
                        event.stop_propagation();
                        selected.set(Some(keyboard_times[next].clone()));
                        visible.set(true);
                    },
                    for y in [0, 25, 50, 75, 100] {
                        span { class: "ui-plot-guide", top: "{y}%", aria_hidden: "true" }
                    }
                    if kind == ChartKind::Bar {
                        span { class: "ui-plot-zero", top: "{domain.y(0.)}%", aria_hidden: "true" }
                    }
                    for (n, line) in series.iter().enumerate() {
                        div { key: "{line.name}", class: "ui-plot-line", "data-slot": "{line.slot as u8}", aria_hidden: "true",
                            svg { class: "ui-plot-svg", "aria-hidden": "true", width: "100%", height: "100%", view_box: "0 0 100 100", preserve_aspect_ratio: "none",
                                if kind == ChartKind::Bar {
                                    {bars(&line.values, domain, count, n, series.len())}
                                } else {
                                    path { class: "ui-trend", d: domain.path(&line.values, count), stroke_dasharray: line.slot.dash() }
                                }
                            }
                            for i in 0..count {
                                if let Some(point) = sample(&line.values, i) {
                                    if show_marker(i) {
                                        span { class: "ui-plot-dot", aria_hidden: "true",
                                            left: "{marker_x(i, n)}%", top: "{domain.y(point)}%",
                                            svg { view_box: "0 0 10 10", width: "10", height: "10",
                                                path { class: "ui-symbol", d: line.slot.marker() }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "ui-plot-zones", aria_hidden: "true",
                        for time in &timestamps {
                            span {
                                key: "{time}",
                                onpointerenter: {
                                    let time = time.clone();
                                    move |_| { selected.set(Some(time.clone())); visible.set(true); }
                                },
                                onpointerdown: {
                                    let time = time.clone();
                                    move |_| { selected.set(Some(time.clone())); visible.set(true); }
                                }
                            }
                        }
                    }
                    if visible() {
                        span { class: "ui-plot-cursor", left: "{position}%", aria_hidden: "true" }
                    }
                }
                div { class: "ui-sample-axis ui-x-axis", aria_hidden: "true",
                    span { width: tick_width.clone(), "{timestamps[0]}" }
                    if count > 2 && (kind == ChartKind::Line || count % 2 == 1) {
                        span { width: tick_width.clone(), "{timestamps[last/2]}" }
                    }
                    if count > 1 {
                        span { width: tick_width.clone(), "{timestamps[last]}" }
                    }
                }
            }
            if visible() {
                div { class: "ui-chart-readout", aria_hidden: "true", "{timestamp} {time_zone} · {value}" }
            }
            details { class: "ui-chart-data", open: show_data,
                summary { "View data" }
                div { role: "region", aria_label: "{title} samples", tabindex: "0", class: "ui-data-scroll",
                    table { class: "ui-samples",
                        caption { "{title} · {period} · {unit}" }
                        thead { tr {
                            th { scope: "col", "Time ({time_zone})" }
                            for line in &series {
                                th { key: "{line.name}", scope: "col", "{line.name}" }
                            }
                        } }
                        tbody {
                            for (i, time) in timestamps.iter().enumerate() {
                                tr { key: "{time}",
                                    th { scope: "row", "{time}" }
                                    for line in &series {
                                        td { key: "{line.name}", "{display(sample(&line.values, i))}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) use CSS as CHART_CSS;
pub(crate) const CSS: &str = r#"
.ui-stat,.ui-chart {
    display:grid; grid-template-columns:minmax(0,1fr); min-inline-size:0; max-inline-size:100%;
    background:var(--surface); color:var(--text); border:var(--stroke-hairline) solid var(--card-edge,var(--border));
    border-radius:var(--radius-panel); padding:var(--space-6); overflow-wrap:anywhere; gap:var(--space-4); align-content:start
}
.ui-stat {gap:var(--space-2); min-block-size:120px; align-content:space-between; background:var(--canvas-band,var(--surface))}
.ui-stat[data-linked=true] {
    position:relative; isolation:isolate; border-color:var(--card-edge,var(--edge));
    transition:border-color var(--motion-base) var(--ease-exit)
}
.ui-stat .ui-stretched::after {content:""; position:absolute; inset:0; z-index:1}
.ui-stat:has(.ui-stretched:hover),.ui-data-hover .ui-stat[data-linked=true] {
    background:var(--canvas-band,var(--surface)); border-color:var(--card-edge-hover,var(--text));
    transition-timing-function:var(--ease-standard)
}
.ui-stat:has(.ui-stretched:active),.ui-data-active .ui-stat[data-linked=true] {background:var(--selected)}
.ui-data-focus .ui-stat .ui-stretched,.ui-data-focus .ui-plot {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)
}
.ui-stat h3,.ui-sample-axis,.ui-chart-data summary,.ui-disclosure > summary {
    margin:0; color:var(--muted); font:var(--type-label);
    letter-spacing:var(--tracking-label); text-transform:none; font-variant-numeric:tabular-nums
}
.ui-stat h3 a {color:var(--text)}
.ui-stat-reading {display:flex; min-inline-size:0; align-items:center; justify-content:space-between; gap:var(--space-2)}
.ui-stat-value,.ui-counter {
    font:var(--type-heading); line-height:1; letter-spacing:var(--tracking-heading);
    font-variant-numeric:tabular-nums; min-inline-size:0
}
.ui-stat > .ui-stat-value {font-size:2rem}
.ui-stat-unit {font:var(--type-body); letter-spacing:var(--tracking-body); color:var(--muted)}
.ui-chart-head,.ui-chart-legend,.ui-stat-change {display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2)}
:where(.ui-chart-head,.ui-chart-legend,.ui-stat-change) > * {max-inline-size:100%}
.ui-stat-change {color:var(--muted); font:var(--type-body); letter-spacing:var(--tracking-body); font-variant-numeric:tabular-nums}
.ui-stat-change .ui-icon {color:var(--text)}
/* Keep the real value in flow. Only the decorative frames below it move. */
.ui-counter {display:inline-block; max-inline-size:100%; overflow:hidden; vertical-align:bottom}
.ui-counter-track {display:block; position:relative}
.ui-counter-steps {display:none}
@media (prefers-reduced-motion:no-preference) {
    /* Each frame occupies exactly the final value's height, even at 200% zoom. */
    .ui-counter-steps {position:absolute; inset-inline:0; inset-block-start:100%; display:block; block-size:100%; user-select:none}
    .ui-counter-steps span {display:block; block-size:100%; overflow:hidden}
    .ui-counter-track:has(.ui-counter-steps) {animation:ui-count 240ms steps(12,end)}
    @keyframes ui-count {from {transform:translateY(-1200%)} to {transform:translateY(0)}}
}
.ui-spark {display:block; flex:1 1 0; min-inline-size:0; inline-size:96px; max-inline-size:96px; container:ui-spark / inline-size}
.ui-spark svg {display:block; inline-size:100%; max-inline-size:100%; block-size:32px; padding-block:var(--space-half); overflow:visible; background:var(--surface)}
.ui-stat .ui-spark svg {background:transparent}
@container ui-spark (width < 96px) {.ui-stat .ui-spark svg {display:none}}
.ui-chart {margin:0; container:ui-chart / inline-size; font-variant-numeric:tabular-nums}
.ui-chart-head {justify-content:space-between}
/* Preserve the case of units and time zone identifiers. */
.ui-chart-head .ui-data-caption {font:var(--type-body); letter-spacing:var(--tracking-body); text-transform:none}
.ui-chart-legend {column-gap:var(--space-5)}
.ui-chart-grid,.ui-chart-legend,.ui-chart-data,.ui-plot {
    min-inline-size:0; inline-size:100%; max-inline-size:100%
}
.ui-chart-grid {display:grid; grid-template-columns:fit-content(28%) minmax(0,1fr); gap:var(--space-3); padding:var(--space-2)}
.ui-legend-item {display:inline-flex; gap:var(--space-1h); align-items:center; min-inline-size:0; max-inline-size:100%}
.ui-legend-item svg {flex:none}
.ui-chart [data-slot="1"],.ui-spark[data-slot="1"] {--mark:var(--series-1)}
.ui-chart [data-slot="2"],.ui-spark[data-slot="2"] {--mark:var(--series-2)}
.ui-chart [data-slot="3"],.ui-spark[data-slot="3"] {--mark:var(--series-3)}
.ui-chart [data-slot="4"],.ui-spark[data-slot="4"] {--mark:var(--series-4)}
.ui-chart [data-slot="5"],.ui-spark[data-slot="5"] {--mark:var(--series-5)}
.ui-chart [data-slot="6"],.ui-spark[data-slot="6"] {--mark:var(--series-6)}
.ui-plot {min-block-size:180px; block-size:clamp(180px,20cqi,232px); position:relative; cursor:crosshair; touch-action:pan-y}
.ui-plot-line,.ui-plot-zones,.ui-plot-svg {position:absolute; inset:0; inline-size:100%; max-inline-size:100%; block-size:100%; overflow:visible}
.ui-trend {
    fill:none; stroke:var(--mark,var(--series-1)); stroke-width:min(2,var(--chart-stroke));
    stroke-linecap:square; stroke-linejoin:bevel; vector-effect:non-scaling-stroke
}
.ui-spark .ui-trend {stroke-width:min(2,var(--chart-spark))}
.ui-symbol {stroke:var(--mark); fill:var(--surface); stroke-width:2; stroke-linecap:square; stroke-linejoin:bevel}
.ui-plot-bar {fill:var(--mark); shape-rendering:crispEdges}
.ui-plot-zero {position:absolute; inline-size:100%; border-block-start:var(--stroke-hairline) solid var(--edge)}
.ui-plot-dot {position:absolute; width:10px; height:10px; transform:translate(-50%,-50%)}
.ui-plot-dot svg {display:block}
.ui-chart[data-kind=bar] .ui-plot-dot {background:var(--surface)}
.ui-plot-guide {position:absolute; inline-size:100%; border-block-start:var(--stroke-hairline) dashed var(--border)}
.ui-sample-axis {display:flex; justify-content:space-between; gap:var(--space-2)}
.ui-y-axis {flex-direction:column; text-align:end; text-transform:none; margin-block:calc(-1 * var(--space-2))}
.ui-x-axis {grid-column:2; direction:ltr}
.ui-chart[data-kind=bar] .ui-x-axis {gap:0; text-align:center}
.ui-chart[data-kind=bar] .ui-x-axis span {min-inline-size:min(6ch,50%)}
@container ui-chart (width < 30rem) {
    .ui-x-axis span:nth-child(2):not(:last-child) {display:none}
    .ui-chart-legend {display:grid; grid-template-columns:repeat(2,minmax(0,1fr))}
}
@container ui-chart (width < 15.5rem) { .ui-chart-legend {grid-template-columns:minmax(0,1fr)} }
.ui-plot-zones {display:flex; direction:ltr}
.ui-plot-zones span {flex:2}
.ui-plot-zones span:is(:first-child,:last-child) {flex:1}
.ui-chart[data-kind=bar] .ui-plot-zones span {flex:1}
.ui-plot-cursor {position:absolute; inset-block:0; border-left:var(--stroke-hairline) dashed var(--text); pointer-events:none}
.ui-chart-readout {
    background:var(--raised); border:var(--stroke-hairline) solid var(--edge); padding:var(--space-2); color:var(--text);
    font:var(--type-code); letter-spacing:var(--tracking-code); font-variant-numeric:tabular-nums
}
.ui-chart-data summary,.ui-disclosure > summary {cursor:pointer; color:var(--accent); inline-size:fit-content; max-inline-size:100%; padding-block:var(--space-1h)}
.ui-samples {white-space:nowrap}
.ui-samples caption {text-align:start; padding:var(--space-2); white-space:normal}
.ui-samples :is(th,td):not(:first-child) {text-align:end}
.ui-samples tbody {font-family:var(--font-mono,ui-monospace); font-variant-numeric:tabular-nums}
@media (prefers-reduced-motion:reduce) {
    .ui-counter-track,.ui-stat[data-linked=true],.ui-chart *,.ui-spark * {animation:none; transition:none}
}
@media (forced-colors:active) {
    .ui-trend,.ui-symbol {stroke:CanvasText}
    .ui-plot-bar {fill:CanvasText}
    .ui-symbol {fill:Canvas}
    .ui-plot-cursor {border-color:Highlight}
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_formatting_is_exact_through_the_full_integer_range() {
        assert_eq!(format_count(0, ","), "0");
        assert_eq!(format_count(999, ","), "999");
        assert_eq!(format_count(1000, ","), "1,000");
        assert_eq!(format_count(987_654_321, ""), "987654321");
        assert_eq!(format_count(987_654_321, " "), "987 654 321");
        assert_eq!(format_count(u64::MAX, "."), "18.446.744.073.709.551.615");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn counter_ssr_only_exposes_the_final_value_and_preserves_formatted_metrics() {
        let html = dioxus::ssr::render_element(rsx! {
            AnimatedCounter { value: 1_234_567 }
            StatTile { label: "Waiting", animate: true, reading: Reading::Available {
                value: "1200".into(), unit: "players".into(), comparison: "+12 over one hour".into(),
                samples: vec![],
            }}
            StatTile { label: "Tick time", animate: true, reading: Reading::Available {
                value: "19.70".into(), unit: "ms".into(), comparison: "−0.5 over one hour".into(),
                samples: vec![],
            }}
        });
        assert_eq!(html.matches("class=\"ui-counter\"").count(), 2);
        assert!(html.contains(">1,234,567</span>"));
        assert!(html.contains(">1,200</span>"));
        assert!(html.contains(">19.70<span"));
        assert!(html.contains("data-trend=\"up\""));
        assert!(html.contains("data-trend=\"down\""));
        assert!(!html.contains("ui-counter-steps"));
        assert!(!html.contains("aria-live"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn chart_axes_are_compact_but_samples_and_accessible_values_are_exact() {
        let html = dioxus::ssr::render_element(rsx! {
            Chart { title: "Budget", period: "Last hour", unit: "MiB", time_zone: "UTC",
                timestamps: vec!["11:00".into(), "12:00".into()],
                series: vec![ChartSeries { slot: SeriesSlot::Circle, name: "Lobby".into(),
                    values: vec![Some(0.), Some(1234.5)] }],
            }
        });
        assert!(html.contains(">1.2k</span>"));
        assert!(html.contains("aria-valuetext=\"12:00 UTC · Lobby 1,234.5 MiB\""));
        assert!(html.contains("<td>1,234.5</td>"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bars_and_sparks_expose_gaps_zero_and_signed_readings_as_text() {
        let html = dioxus::ssr::render_element(rsx! {
            Sparkline { kind: ChartKind::Bar, slot: SeriesSlot::Diamond,
                samples: vec![Some(-2.5), None, Some(0.), Some(2.5)] }
            Sparkline { samples: vec![] }
            Chart { title: "Queue change", kind: ChartKind::Bar, time_zone: "UTC", unit: "players",
                period: "Last hour", initial_sample: "15:00",
                timestamps: vec!["15:00".into(), "15:20".into(), "15:40".into(), "16:00".into()],
                series: vec![ChartSeries { slot: SeriesSlot::Plus, name: "Lobby".into(),
                    values: vec![Some(-2.5), None, Some(0.), Some(2.5)] }],
            }
        });
        assert!(
            html.contains(
                "role=\"img\" aria-label=\"Trend, oldest first. -2.5, No sample, 0, 2.5\""
            )
        );
        assert_eq!(html.matches("class=\"ui-spark\"").count(), 1);
        assert!(html.contains("aria-valuetext=\"15:00 UTC · Lobby -2.5 players\""));
        assert!(html.contains("left:12.5%;"));
        assert!(html.contains("top:50%;"));
        assert!(html.contains("width:25%;"));
        assert!(html.contains("<caption>Queue change · Last hour · players</caption>"));
        assert!(html.contains("<th scope=\"col\">Time (UTC)</th>"));
        for value in ["-2.5", "No sample", "0", "2.5"] {
            assert!(html.contains(&format!("<td>{value}</td>")));
        }
        // Three finite bars in each SVG and one key in the chart legend.
        assert_eq!(html.matches("class=\"ui-plot-bar\"").count(), 7);
        assert_eq!(html.matches("height=\"50\"").count(), 4);
        assert!(!html.contains("NaN"));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn a_sparkline_requires_two_distinct_finite_readings() {
        for samples in [
            vec![],
            vec![Some(3.)],
            vec![Some(3.), None, Some(3.)],
            vec![Some(0.), Some(-0.), Some(f64::NAN), Some(f64::INFINITY)],
        ] {
            let html = dioxus::ssr::render_element(rsx! { Sparkline { samples } });
            assert!(!html.contains("ui-spark") && !html.contains("<svg"));
        }
        let html = dioxus::ssr::render_element(rsx! {
            Sparkline { samples: vec![Some(0.), Some(1.)] }
        });
        assert!(html.contains("ui-trend"));
    }

    #[test]
    fn grouped_bars_keep_the_cursor_between_series() {
        assert_eq!(ChartKind::Bar.center(0, 2), 25.0);
        assert_eq!(bar_center(0, 2, 0, 2), 15.0);
        assert_eq!(bar_center(0, 2, 1, 2), 35.0);
        assert_eq!(bar_center(1, 2, 0, 1), 75.0);
    }

    #[test]
    fn large_finite_samples_stay_in_the_plot() {
        let domain = Domain::from_values([f64::MIN, f64::MAX].into_iter(), true);
        assert_eq!(domain.y(0.0), 50.0);
        assert_eq!(domain.y(f64::MIN), 100.0);
        assert_eq!(domain.y(f64::MAX), 0.0);
        let constant = Domain::from_values([f64::MAX].into_iter(), false);
        assert!(constant.y(f64::MAX).is_finite());
    }

    #[test]
    fn stylesheet_includes_the_chart_rules_once_and_keeps_alternate_presentations() {
        assert_eq!(crate::stylesheet().matches(CSS).count(), 1);
        for slot in 1..=6 {
            assert!(CSS.contains(&format!("--mark:var(--series-{slot})")));
        }
        for rule in [
            ".ui-stat h3",
            ".ui-stat-reading",
            ".ui-stat-value",
            ".ui-stat-unit",
            ".ui-stat-change",
            ".ui-spark svg",
            "@container ui-spark",
            ".ui-chart {",
            ".ui-chart-grid",
            ".ui-chart-legend",
            ".ui-legend-item svg",
            ".ui-plot {",
            ".ui-plot-line",
            ".ui-plot-svg",
            ".ui-spark .ui-trend",
            "vector-effect:non-scaling-stroke",
            ".ui-symbol",
            ".ui-plot-dot",
            ".ui-plot-guide",
            ".ui-sample-axis",
            ".ui-y-axis",
            ".ui-x-axis span:nth-child(2):not(:last-child)",
            "@container ui-chart (width < 30rem)",
            "@container ui-chart (width < 15.5rem)",
            ".ui-plot-zones span:is(:first-child,:last-child)",
            ".ui-plot-cursor",
            ".ui-chart-readout",
            ".ui-chart-data summary",
            ".ui-disclosure > summary {cursor:pointer; color:var(--accent)",
            ".ui-samples {",
            ".ui-samples caption",
            ".ui-samples :is(th,td):not(:first-child)",
            "@media (forced-colors:active)",
            "stroke:CanvasText",
            "fill:Canvas",
            "border-color:Highlight",
            "@media (prefers-reduced-motion:no-preference)",
            "@media (prefers-reduced-motion:reduce)",
        ] {
            assert!(CSS.contains(rule), "missing chart rule {rule}");
        }
    }

    #[test]
    fn missing_readings_break_the_path_and_stay_missing_in_text() {
        let values = vec![Some(1.0), None, Some(0.0), Some(f64::NAN), Some(2.0)];
        let domain = Domain::from_values(values.iter().flatten().copied(), true);
        let path = domain.path(&values, values.len());
        assert_eq!(path.matches('M').count(), 3);
        assert!(!path.contains("NaN"));
        assert_eq!(display(sample(&values, 1)), "No sample");
        assert_eq!(display(sample(&values, 2)), "0");
        assert_eq!(display(sample(&values, 3)), "No sample");
    }

    #[test]
    fn single_and_constant_readings_have_a_finite_position() {
        let domain = Domain::from_values([4.0].into_iter(), false);
        assert_eq!(domain.path(&[Some(4.0)], 1), "M50.000 50.000h0");
    }
}
