use dioxus::prelude::*;

use crate::{Glyph, Icon};

/// A metric is either a confirmed, formatted reading or explicitly unavailable.
#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    /// A locale-formatted value, a unit, a signed comparison with a named
    /// interval, and equally spaced samples (missing samples leave gaps).
    Available {
        /// Formatted value, without the unit.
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

/// A compact live metric. The comparison and sparkline share the same interval.
#[component]
pub fn StatTile(label: String, reading: Reading, href: Option<String>) -> Element {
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
                        div { class: "ui-stat-value", "{value}" span { " {unit}" } }
                        if !samples.is_empty() {
                            Sparkline { samples }
                        }
                    }
                    div { class: "ui-stat-change",
                        if comparison.starts_with('+') {
                            Icon { glyph: Glyph::ArrowUp }
                        } else if comparison.starts_with(['-', '−']) {
                            Icon { glyph: Glyph::ArrowDown }
                        }
                        "{comparison}"
                    }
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

fn sample(values: &[Option<f64>], index: usize) -> Option<f64> {
    values
        .get(index)
        .copied()
        .flatten()
        .filter(|x| x.is_finite())
}

fn display(value: Option<f64>) -> String {
    value.map_or_else(|| "No sample".into(), |value| value.to_string())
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
            low -= margin;
            high += margin;
        }
        Self { low, high }
    }

    fn y(self, value: f64) -> f64 {
        (self.high - value) * 100.0 / (self.high - self.low)
    }

    // M starts a new subpath after every gap. A zero-length segment with
    // round caps also makes an isolated reading visible on a sparkline.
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

/// A small single-series line with an accessible text equivalent.
#[component]
pub fn Sparkline(samples: Vec<Option<f64>>) -> Element {
    let domain = Domain::from_values(samples.iter().flatten().copied(), false);
    let path = domain.path(&samples, samples.len());
    let values = (0..samples.len())
        .map(|i| display(sample(&samples, i)))
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        span { class: "ui-spark", role: "img", aria_label: "Trend, oldest first. {values}",
            svg { "aria-hidden": "true", width: "100%", height: "32", view_box: "0 0 100 100", preserve_aspect_ratio: "none",
                path { class: "ui-trend", d: path }
            }
        }
    }
}

/// A line chart of equally spaced samples. Supply unique, human-readable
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
    let position = x(index, count);
    let keyboard_times = timestamps.clone();
    let focus_time = timestamp.clone();

    rsx! {
        figure { class: "ui-chart", aria_label: "{title}",
            figcaption { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
                span { class: "ui-data-caption", "{period} · {unit} · {time_zone}" }
            }
            div { class: "ui-chart-legend",
                for line in &series {
                    span { key: "{line.name}", class: "ui-legend-item", "data-slot": "{line.slot as u8}",
                        svg { "aria-hidden": "true", width: "32", height: "12", view_box: "0 0 32 12",
                            path { class: "ui-trend", d: "M0 6H32", stroke_dasharray: line.slot.dash() }
                            path { class: "ui-symbol", transform: "translate(11 1)", d: line.slot.marker() }
                        }
                        span { "{line.name}" }
                    }
                }
            }
            div { class: "ui-chart-grid",
                div { class: "ui-sample-axis ui-y-axis", aria_hidden: "true",
                    span { "{domain.high}" }
                    span { "{domain.low}" }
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
                        span { class: "ui-plot-guide", style: "top:{y}%", aria_hidden: "true" }
                    }
                    for line in &series {
                        div { key: "{line.name}", class: "ui-plot-line", "data-slot": "{line.slot as u8}", aria_hidden: "true",
                            svg { class: "ui-plot-svg", "aria-hidden": "true", width: "100%", height: "100%", view_box: "0 0 100 100", preserve_aspect_ratio: "none",
                                path { class: "ui-trend", d: domain.path(&line.values, count), stroke_dasharray: line.slot.dash() }
                            }
                            for i in 0..count {
                                if let Some(point) = sample(&line.values, i) {
                                    if i % count.div_ceil(24) == 0 || i == last || (visible() && i == index) {
                                        svg { class: "ui-plot-dot", "aria-hidden": "true", view_box: "0 0 10 10",
                                            style: "left:{x(i, count)}%;top:{domain.y(point)}%",
                                            path { class: "ui-symbol", d: line.slot.marker() }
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
                        span { class: "ui-plot-cursor", style: "left:{position}%", aria_hidden: "true" }
                    }
                }
                div { class: "ui-sample-axis ui-x-axis", aria_hidden: "true",
                    span { "{timestamps[0]}" }
                    if count > 2 {
                        span { "{timestamps[last/2]}" }
                    }
                    if count > 1 {
                        span { "{timestamps[last]}" }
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

#[cfg(test)]
mod tests {
    use super::*;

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
