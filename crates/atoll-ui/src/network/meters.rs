//! Network readings. Owners supply a single authorized snapshot and assign
//! series slots by identity so colors survive reordering and refreshes.

use super::{SampleTable, count, duration};
use crate::{SeriesSlot, Status, StatusPill, format_number};
use dioxus::prelude::*;

/// Scale and direction of a [Gauge].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaugeKind {
    /// Share of the available CPU budget, in percent.
    Cpu,
    /// Share of the available memory budget, in percent.
    Memory,
    /// Ticks per second on a 20 TPS server. Lower readings are worse.
    Tps,
}

/// A bounded reading with inclusive warning and critical thresholds. CPU and
/// memory default to 75% and 90%. Tick rate defaults to 18 and 15 TPS.
#[component]
pub fn Gauge(
    kind: GaugeKind,
    value: Option<f64>,
    warning: Option<f64>,
    critical: Option<f64>,
) -> Element {
    let (label, max, unit) = match kind {
        GaugeKind::Cpu => ("CPU", 100.0, "%"),
        GaugeKind::Memory => ("Memory", 100.0, "%"),
        GaugeKind::Tps => ("Tick rate", 20.0, " TPS"),
    };
    let low = kind == GaugeKind::Tps;
    let warning = warning.unwrap_or(if low { 18.0 } else { 75.0 });
    let critical = critical.unwrap_or(if low { 15.0 } else { 90.0 });
    let range = 0.0..=max;
    if !range.contains(&warning)
        || !range.contains(&critical)
        || if low {
            warning <= critical
        } else {
            warning >= critical
        }
    {
        return unavailable(label, "Check the thresholds.");
    }
    let Some(value) = value.filter(|v| range.contains(v)) else {
        return unavailable(label, "No sample");
    };
    let reached = |threshold| {
        if low {
            value <= threshold
        } else {
            value >= threshold
        }
    };
    let (status, text, slot) = if reached(critical) {
        (Status::Failed, "Critical", SeriesSlot::Cross)
    } else if reached(warning) {
        (Status::Degraded, "Warning", SeriesSlot::Triangle)
    } else {
        (Status::Healthy, "Healthy", SeriesSlot::Square)
    };
    let comparison = if low { "≤" } else { "≥" };
    let reading = format!("{}{unit}", format_number(value));
    let arc = "M14 100A86 86 0 0 1 186 100";
    rsx! {
        section { class: "ui-chart ui-gauge",
            div { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{label}" }
                StatusPill { status, label: text }
            }
            div { class: "ui-gauge-dial", role: "meter", aria_label: label,
                aria_valuemin: "0", aria_valuemax: "{max}", aria_valuenow: "{value}",
                aria_valuetext: "{reading} · {text}", "data-long": "{reading.len() > 8}",
                svg { "aria-hidden": "true", view_box: "0 0 200 102", fill: "none", stroke_width: "19",
                    path { d: arc, stroke: "var(--edge)", stroke_width: "21" }
                    path { d: arc, stroke: "var(--canvas-band)" }
                    path { d: arc, "data-slot": "{slot as u8}", stroke: "var(--mark)",
                        path_length: "100", stroke_dasharray: "{value / max * 100.0} 100" }
                    for step in 1..20 {
                        path { d: "M4 100H24", transform: "rotate({step * 9} 100 100)",
                            stroke: "var(--surface)", stroke_width: "2" }
                    }
                    for point in [warning, critical] {
                        g { transform: "rotate({point / max * 180.0} 100 100)",
                            path { d: "M1 100H28", stroke: "var(--surface)", stroke_width: "5" }
                            path { d: "M1 100H28", stroke: "var(--text)", stroke_width: "3" }
                        }
                    }
                }
                span { class: "ui-stat-value", "{reading}" }
            }
            div { class: "ui-gauge-key",
                span { "Warning {comparison} {format_number(warning)}{unit}" }
                span { "Critical {comparison} {format_number(critical)}{unit}" }
            }
        }
    }
}

/// One game, priority lane or resource category in the owner's display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkSlice {
    /// Unique human-readable name.
    pub label: String,
    /// Current count, in the same unit as every other slice.
    pub value: u64,
    /// Stable chart color for this category.
    pub slot: SeriesSlot,
}

fn total(slices: &[NetworkSlice]) -> Option<u64> {
    slices
        .iter()
        .try_fold(0_u64, |sum, s| sum.checked_add(s.value))
}

fn unavailable(title: &str, message: &str) -> Element {
    rsx! {
        section { class: "ui-chart",
            h3 { class: "ui-data-heading", "{title}" }
            p { "{message}" }
        }
    }
}

fn percent(value: u64, total: u64) -> f64 {
    value as f64 / total as f64 * 100.0
}

// Keep a small nonempty share distinct from an empty game, even at u64::MAX.
fn share(value: u64, total: u64) -> String {
    if total == 0 {
        return "No share".into();
    }
    let scale = u128::from(total);
    let tenths = (u128::from(value) * 1000 + scale / 2) / scale;
    match tenths {
        0 if value != 0 => "<0.1%".into(),
        1000 if value != total => ">99.9%".into(),
        n if n.is_multiple_of(10) => format!("{}%", n / 10),
        n => format!("{}.{}%", n / 10, n % 10),
    }
}

fn legend(slices: &[NetworkSlice], unit: &str, players: Option<u64>) -> Element {
    rsx! {
        dl { class: "ui-network-legend",
            for part in slices {
                div { key: "{part.label}", "data-slot": "{part.slot as u8}",
                    dt { span { aria_hidden: "true" } "{part.label}" }
                    dd {
                        "{count(part.value)}{unit}"
                        if let Some(total) = players {
                            span { " · {share(part.value, total)}" }
                        }
                    }
                }
            }
        }
    }
}

/// Player counts and shares in game order, clockwise from twelve o'clock.
/// A measured all-zero snapshot retains the rows and has no defined shares.
#[component]
pub fn Donut(
    title: String,
    games: Vec<NetworkSlice>,
    #[props(default)] show_data: bool,
) -> Element {
    if games.is_empty() {
        return unavailable(&title, "No games");
    }
    let Some(players) = total(&games) else {
        return unavailable(&title, "Player total unavailable");
    };
    let rows = games
        .iter()
        .map(|game| {
            vec![
                game.label.clone(),
                count(game.value),
                share(game.value, players),
            ]
        })
        .collect();
    // Reserve a narrow separator between neighboring arcs without obscuring
    // small games. Keep the actual start angle and the text share exact.
    let mut offset = 0;
    let arcs = games.iter().filter(|s| s.value > 0).map(|s| {
        let start = percent(offset, players);
        offset += s.value;
        let length = percent(s.value, players);
        let gap = if s.value == players {
            0.0
        } else {
            (length * 0.1).min(0.5)
        };
        (s, start, length - gap)
    });
    rsx! {
        figure { class: "ui-chart ui-donut", aria_label: "{title}",
            figcaption { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
            }
            div { class: "ui-donut-body",
                if players > 0 {
                    div { class: "ui-donut-ring", "data-long": "{players > 99_999}",
                        svg { "aria-hidden": "true", view_box: "0 0 100 100", fill: "none", stroke_width: "16",
                            for (game, start, length) in arcs {
                                circle { key: "{game.label}", "data-slot": "{game.slot as u8}", stroke: "var(--mark)",
                                    cx: "50", cy: "50", r: "42", path_length: "100", transform: "rotate(-90 50 50)",
                                    stroke_dasharray: "{length} 100", stroke_dashoffset: "{-start}" }
                            }
                        }
                        div {
                            div { class: "ui-stat-value", "{count(players)}" }
                            span { class: "ui-data-caption", "Players" }
                        }
                    }
                } else {
                    p { "No players online" }
                }
                {legend(&games, "", Some(players))}
            }
            SampleTable {
                caption: title.clone(), headers: vec!["Game".into(), "Players".into(), "Share".into()],
                rows, show_data,
            }
        }
    }
}

// The visible reading and legend are the text equivalent. The independent
// marker can lie on either side of the end of the stack.
fn stack(slices: &[NetworkSlice], scale: u64, marker: Option<f64>) -> Element {
    rsx! {
        div { class: "ui-network-track", aria_hidden: "true",
            for part in slices.iter().filter(|part| part.value > 0) {
                span { key: "{part.label}", "data-slot": "{part.slot as u8}",
                    width: "{percent(part.value, scale)}%" }
            }
            if let Some(point) = marker {
                span { class: "ui-network-marker",
                    ..vec![Attribute::new("inset-inline-start", format!("{point}%"), Some("style"), false)]
                }
            }
        }
    }
}

/// One-based rank in a queue. Pass lanes in priority order, totaling `size`,
/// or omit them when only the total is known. Omit an unknown wait estimate.
#[component]
pub fn QueueMeter(
    title: String,
    size: u64,
    position: Option<u64>,
    wait_seconds: Option<u64>,
    #[props(default)] lanes: Vec<NetworkSlice>,
) -> Element {
    let valid = lanes.is_empty() || total(&lanes) == Some(size);
    if size == 0 && !valid {
        return unavailable(&title, "Lane counts do not match the queue size.");
    }
    if size == 0 {
        return unavailable(&title, "Queue empty");
    }
    let position = position.filter(|p| (1..=size).contains(p));
    let marker = position.map(|p| (p as f64 - 0.5) / size as f64 * 100.0);
    rsx! {
        section { class: "ui-chart ui-queue-meter",
            div { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
                span { class: "ui-data-caption", "{count(size)} waiting" }
            }
            div { class: "ui-chart-head",
                if let Some(rank) = position {
                    span { class: "ui-stat-value",
                        span { class: "ui-stat-unit", "Position " }
                        "{count(rank)}"
                    }
                } else {
                    span { "Position unavailable" }
                }
                if let Some(seconds) = wait_seconds {
                    span { "Estimated wait {duration(seconds)}" }
                } else {
                    span { "Wait unknown" }
                }
            }
            if valid {
                {stack(&lanes, size, marker)}
                if !lanes.is_empty() {
                    span { class: "ui-data-caption", "Priority lanes" }
                    {legend(&lanes, "", None)}
                }
            } else {
                p { "Lane counts do not match the queue size." }
            }
        }
    }
}

/// Stacked usage against physical capacity, with a marker at the configured
/// limit. Usage above capacity extends the scale to keep all segments visible.
#[component]
pub fn ResourceBar(
    title: String,
    unit: String,
    capacity: u64,
    limit: u64,
    usage: Vec<NetworkSlice>,
) -> Element {
    if usage.is_empty() {
        return unavailable(&title, "No sample");
    }
    if capacity == 0 || limit > capacity {
        return unavailable(&title, "Check capacity and limit.");
    }
    let Some(used) = total(&usage) else {
        return unavailable(&title, "Usage total unavailable");
    };
    let scale = capacity.max(used);
    rsx! {
        section { class: "ui-chart ui-resource-bar",
            div { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
                if used > limit {
                    StatusPill { status: Status::Failed, label: "Over limit" }
                } else if used == limit {
                    StatusPill { status: Status::Degraded, label: "At limit" }
                }
            }
            div { class: "ui-chart-head",
                span { class: "ui-stat-value",
                    "{count(used)}"
                    span { class: "ui-stat-unit", " / {count(capacity)} {unit}" }
                }
                span { "Limit {count(limit)} {unit}" }
            }
            {stack(&usage, scale, Some(percent(limit, scale)))}
            {legend(&usage, &format!(" {unit}"), None)}
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-gauge-dial,.ui-donut-ring {
    display:grid; grid-template-columns:minmax(0,1fr); justify-items:center; text-align:center;
    justify-self:center; inline-size:min(100%,12rem); gap:var(--space-2)
}
.ui-gauge-dial svg,.ui-donut-ring svg { display:block; inline-size:100%; block-size:auto }
.ui-gauge-dial .ui-stat-value { font:var(--type-metric); letter-spacing:var(--tracking-metric); align-self:end }
.ui-gauge-key {
    display:flex; flex-wrap:wrap; justify-content:space-between; color:var(--muted);
    gap:var(--space-2); font:var(--type-code); letter-spacing:var(--tracking-code)
}
.ui-donut-body { display:grid; align-items:center; gap:var(--space-6); grid-template-columns:minmax(0,1fr) }
.ui-donut-ring { align-items:center }
@container ui-chart (width >= 12rem) {
    :is(.ui-donut-ring,.ui-gauge-dial)[data-long=false] > * { grid-area:1/1 }
}
@container ui-chart (width >= 28rem) {
    .ui-donut-body { grid-template-columns:12rem minmax(0,1fr) }
}
.ui-network-legend { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-2) }
.ui-network-legend > div {
    display:flex; align-items:baseline; justify-content:space-between; flex-wrap:wrap; gap:var(--space-1) var(--space-3)
}
.ui-network-legend dt { display:flex; align-items:center; gap:var(--space-2) }
.ui-network-legend dt span { flex:none; inline-size:var(--space-3); block-size:var(--space-3); background:var(--mark) }
.ui-network-legend dd { font:var(--type-code); letter-spacing:var(--tracking-code) }
.ui-network-legend dd span { color:var(--muted) }
.ui-network-track {
    display:flex; position:relative; block-size:var(--space-5); margin-block:var(--space-1);
    background:var(--canvas-band); border:var(--stroke-hairline) solid var(--edge)
}
.ui-network-track [data-slot] { background:var(--mark) }
.ui-network-track [data-slot] + [data-slot] { border-inline-start:var(--stroke-strong) solid var(--surface) }
.ui-network-marker {
    position:absolute; inset-block:calc(-1 * var(--space-1h)); inline-size:var(--stroke-strong);
    margin-inline-start:calc(-1 * var(--stroke-hairline)); background:var(--text); outline:var(--stroke-hairline) solid var(--canvas)
}
.ui-donut summary:hover,.ui-preview-hover > .ui-donut summary { color:var(--text); text-decoration:underline }
.ui-preview-focus > .ui-donut summary { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-donut summary:active,.ui-preview-press > .ui-donut summary { background:var(--selected) }
@media (forced-colors:active) {
    .ui-donut circle,.ui-gauge-dial path[data-slot] { stroke:Highlight }
    .ui-gauge-dial svg > path:nth-child(2) { stroke:Canvas }
    .ui-network-marker,.ui-network-track [data-slot],.ui-network-legend dt span { forced-color-adjust:none; background:Highlight }
    .ui-network-marker { background:CanvasText; outline-color:Canvas }
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn MetersGallery() -> Element {
    use SeriesSlot::{Circle, Diamond, Square, Triangle};
    let slice = |label: &str, value, slot| NetworkSlice {
        label: label.to_owned(),
        value,
        slot,
    };
    let games = vec![
        slice("Survival", 628, Square),
        slice("Sky race", 364, Circle),
        slice("Creative", 192, Diamond),
        slice("Arcade", 100, Triangle),
    ];
    let memory = vec![
        slice("Game servers", 7_168, Circle),
        slice("Lobbies", 2_048, Square),
        slice("Proxies", 1_024, Diamond),
    ];
    rsx! {
        h3 { "Capacity and admission" }
        div { class: "ui-data-examples",
            Gauge { kind: GaugeKind::Cpu, value: 42.0 }
            Gauge { kind: GaugeKind::Memory, value: 83.0 }
            Gauge { kind: GaugeKind::Tps, value: 14.8 }
        }
        div { class: "ui-network-pair",
            Donut { title: "Players by game", games: games.clone(), show_data: true }
            div { class: "ui-stack",
                QueueMeter { title: "Sky race", size: 48, position: 14, wait_seconds: 105,
                    lanes: vec![slice("Rejoining", 5, Triangle), slice("Priority", 12, Diamond), slice("Standard", 31, Circle)] }
                ResourceBar { title: "Memory in use", unit: "MiB", capacity: 16_384, limit: 12_288, usage: memory.clone() }
            }
        }
        div { class: "ui-network-pair",
            QueueMeter { title: "Survival", size: 8, position: 3 }
            ResourceBar { title: "Build memory", unit: "MiB", capacity: 12_288, limit: 9_216, usage: memory }
        }
        div { class: "ui-data-examples",
            Gauge { kind: GaugeKind::Cpu }
            QueueMeter { title: "Arcade", size: 0 }
            ResourceBar { title: "Disk usage", unit: "GiB", capacity: 64, limit: 48, usage: vec![] }
        }
        div { class: "ui-data-examples",
            for (class, title) in [
                ("ui-preview-hover", "Hover"), ("ui-preview-focus", "Focus"), ("ui-preview-press", "Pressed")
            ] {
                div { class,
                    Donut { title, games: games.clone() }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus::ssr::render_element;

    fn slices(first: u64, second: u64) -> Vec<NetworkSlice> {
        vec![
            NetworkSlice {
                label: "Reef".into(),
                value: first,
                slot: SeriesSlot::Diamond,
            },
            NetworkSlice {
                label: "Pier".into(),
                value: second,
                slot: SeriesSlot::Circle,
            },
        ]
    }

    #[test]
    fn gauges_reverse_thresholds_for_tps_and_reject_invalid_readings() {
        let html = render_element(rsx! {
            Gauge { kind: GaugeKind::Cpu, value: 75.0 }
            Gauge { kind: GaugeKind::Memory, value: 85.0, warning: 86.0 }
            Gauge { kind: GaugeKind::Tps, value: 15.0 }
            Gauge { kind: GaugeKind::Cpu, value: f64::NAN }
            Gauge { kind: GaugeKind::Tps, value: 21.0 }
            Gauge { kind: GaugeKind::Tps, value: 19.0, critical: 19.5 }
        });
        for expected in [
            "75% · Warning",
            "85% · Healthy",
            "15 TPS · Critical",
            "Check the thresholds.",
            "aria-valuemax=\"20\"",
            "aria-valuenow=\"15\"",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        assert_eq!(html.matches("role=\"meter\"").count(), 3);
        assert_eq!(html.matches("No sample").count(), 2);
        assert!(!html.contains("NaN"));
    }

    #[test]
    fn shares_preserve_counts_and_distinguish_zero_from_rounded_values() {
        assert_eq!(share(1, 3), "33.3%");
        assert_eq!(share(1, u64::MAX), "<0.1%");
        assert_eq!(share(u64::MAX - 1, u64::MAX), ">99.9%");
        assert_eq!(share(u64::MAX, u64::MAX), "100%");
        assert_eq!(share(0, 0), "No share");
        assert_eq!(total(&slices(u64::MAX, 1)), None);
        let html = render_element(rsx! {
            Donut { title: "Players by game", games: slices(1_200, 400), show_data: true }
        });
        for expected in [
            "ui-chart ui-donut",
            "data-slot=\"4\"",
            "data-slot=\"1\"",
            "aria-label=\"Players by game samples\"",
            "role=\"region\"",
            "tabindex=\"0\"",
            "ui-samples",
            "scope=\"row\">Reef",
            "<td>1,200</td>",
            "<td>75%</td>",
            "<td>25%</td>",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        let empty = render_element(rsx! { Donut { title: "Players", games: slices(0, 0) } });
        assert!(empty.contains("No players online") && empty.contains("<td>0</td>"));
        assert!(!empty.contains("<circle"));
    }

    #[test]
    fn lane_positions_wait_and_limit_are_available_without_the_graphic() {
        let html = render_element(rsx! {
            QueueMeter { title: "Queue", size: 12, position: 2, wait_seconds: 65, lanes: slices(8, 4) }
            QueueMeter { title: "Unknown", size: 8, position: 0 }
            ResourceBar { title: "Memory", capacity: 3_000, limit: 1_500, unit: "MiB", usage: slices(1_000, 900) }
        });
        for expected in [
            "12 waiting",
            "Position ",
            "Estimated wait 1m 5s",
            "Priority lanes",
            "Position unavailable",
            "Wait unknown",
            "Over limit",
            "Limit 1,500 MiB",
            "1,000 MiB",
            "inset-inline-start:50%",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        assert_eq!(html.matches("class=\"ui-network-marker\"").count(), 2);
        let invalid = render_element(rsx! {
            QueueMeter { title: "Queue", size: 1, lanes: slices(3, 5) }
            ResourceBar { title: "Disk", capacity: 0, limit: 0, unit: "GiB", usage: slices(0, 0) }
        });
        assert!(invalid.contains("Lane counts do not match"));
        assert!(invalid.contains("Check capacity"));
        assert!(!invalid.contains("ui-network-track"));
    }
}
