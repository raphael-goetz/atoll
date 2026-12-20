//! Availability and activity histories share a single keyboard stop per plot.

use dioxus::prelude::*;

use super::{SampleTable, count};

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WINDOW: usize = 90;

/// Duration of each interval in an [UptimeBar].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UptimeInterval {
    /// One hour per bar.
    Hourly,
    /// One day per bar.
    #[default]
    Daily,
}

/// The service state reported for the whole interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UptimeStatus {
    /// Operating normally.
    Operational,
    /// Service available with impaired performance.
    Degraded,
    /// Unavailable.
    Outage,
    /// Planned work.
    Maintenance,
    /// No observation, distinct from an outage.
    NoSample,
}

impl UptimeStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Operational => "Operational",
            Self::Degraded => "Degraded",
            Self::Outage => "Outage",
            Self::Maintenance => "Maintenance",
            Self::NoSample => "No sample",
        }
    }
}

/// A labelled time bucket, including the date for hourly buckets that span midnight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UptimeSample {
    /// Local time in the plot's time zone.
    pub time: String,
    /// Last confirmed state for this interval.
    pub status: UptimeStatus,
}

/// A 90-interval service history. Supply unique, equally spaced labels oldest first.
/// Short histories start with explicit gaps. Longer histories show the latest 90.
/// `initial_sample` indexes the displayed window from zero.
#[component]
pub fn UptimeBar(
    title: String,
    time_zone: String,
    samples: Vec<UptimeSample>,
    #[props(default)] interval: UptimeInterval,
    initial_sample: Option<usize>,
    #[props(default)] show_data: bool,
    #[props(default)] disabled: bool,
) -> Element {
    use UptimeStatus::*;
    if samples.is_empty() {
        return no_history(&title, "No uptime samples");
    }
    let period = match interval {
        UptimeInterval::Hourly => "hours",
        UptimeInterval::Daily => "days",
    };
    let start = samples.len().saturating_sub(WINDOW);
    let gaps = WINDOW.saturating_sub(samples.len());
    let readings = (0..gaps)
        .map(|i| Sample {
            time: if i == WINDOW - 2 {
                format!("1 {} before latest", period.trim_end_matches('s'))
            } else {
                format!("{} {period} before latest", WINDOW - 1 - i)
            },
            value: NoSample.label().into(),
            mark: NoSample.label(),
        })
        .chain(samples.into_iter().skip(start).map(|s| Sample {
            time: s.time,
            value: s.status.label().into(),
            mark: s.status.label(),
        }))
        .collect::<Vec<_>>();
    rsx! {
        History {
            title, time_zone, readings, layout: Layout::Uptime, unit: "Status",
            subtitle: "Last 90 {period}", initial_sample, show_data, disabled,
            div { class: "ui-chart-legend",
                for status in [Operational, Degraded, Outage, Maintenance, NoSample] {
                    span { class: "ui-legend-item",
                        span { class: "ui-uptime-mark", aria_hidden: "true", "data-mark": status.label() }
                        "{status.label()}"
                    }
                }
            }
        }
    }
}

/// Non-negative counts. Use `None` for gaps, including stale samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeatmapData {
    /// Exactly 168 hourly values, Monday 00:00 through Sunday 23:00.
    ByHour(Vec<Option<u64>>),
    /// Daily observations laid out in weekly columns.
    Calendar {
        /// Weekday of the first observation from Monday (0) to Sunday (6).
        first_weekday: u8,
        /// Unique date labels and values in chronological order.
        days: Vec<(String, Option<u64>)>,
    },
}

fn heat_level(value: Option<u64>, peak: u64) -> &'static str {
    match value {
        None => "No sample",
        Some(0) => "0",
        Some(n) => match (u128::from(n) * 4).div_ceil(u128::from(peak.max(1))) {
            1 => "1",
            2 => "2",
            3 => "3",
            _ => "4",
        },
    }
}

/// A weekday or calendar heatmap. Four equal positive bands run from zero to
/// the observed peak. A solid strip encodes intensity alongside the shading.
#[component]
pub fn Heatmap(
    title: String,
    unit: String,
    time_zone: String,
    data: HeatmapData,
    initial_sample: Option<usize>,
    #[props(default)] show_data: bool,
    #[props(default)] disabled: bool,
) -> Element {
    let (layout, samples) = match data {
        HeatmapData::ByHour(values) => {
            if !values.is_empty() && values.len() != 168 {
                return no_history(&title, "A full week needs 168 hourly samples.");
            }
            let samples = values
                .into_iter()
                .enumerate()
                .map(|(i, n)| (format!("{} {:02}:00", DAYS[i / 24], i % 24), n))
                .collect();
            (Layout::Hours, samples)
        }
        HeatmapData::Calendar {
            first_weekday,
            days,
        } => {
            if first_weekday > 6 {
                return no_history(&title, "Unknown starting weekday.");
            }
            (Layout::Calendar(first_weekday.into()), days)
        }
    };
    if samples.is_empty() {
        return no_history(&title, "No activity samples");
    }
    let peak = samples.iter().filter_map(|(_, n)| *n).max();
    let readings = samples
        .into_iter()
        .map(|(time, n)| Sample {
            time,
            value: n.map_or_else(|| "No sample".into(), count),
            mark: heat_level(n, peak.unwrap_or_default()),
        })
        .collect::<Vec<_>>();
    let subtitle = if layout == Layout::Hours {
        "Hour by weekday"
    } else {
        "Calendar"
    };
    rsx! {
        History {
            title, time_zone, readings, layout, subtitle: "{subtitle} · {unit}", unit,
            initial_sample, show_data, disabled,
            div { class: "ui-row ui-heat-key",
                if let Some(peak) = peak {
                    span { "0" }
                    span { class: "ui-heat-mark", "data-mark": "0", aria_hidden: "true" }
                    if peak > 0 {
                        for level in 1..=4 {
                            span { class: "ui-heat-mark", "data-mark": "{level}", aria_hidden: "true" }
                        }
                        span { "{count(peak)}" }
                    }
                }
                span { class: "ui-legend-item",
                    span { class: "ui-heat-mark", "data-mark": "No sample", aria_hidden: "true" }
                    "No sample"
                }
            }
        }
    }
}

fn no_history(title: &str, message: &str) -> Element {
    rsx! { section { class: "ui-chart", h3 { class: "ui-data-heading", "{title}" } p { "{message}" } } }
}

#[derive(Clone, Debug, PartialEq)]
struct Sample {
    time: String,
    value: String,
    mark: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    Uptime,
    Hours,
    Calendar(usize),
}

impl Layout {
    fn position(self, i: usize) -> (usize, usize) {
        match self {
            Self::Uptime => (i, 0),
            Self::Hours => (i % 24, i / 24),
            Self::Calendar(offset) => ((i + offset) / 7, (i + offset) % 7),
        }
    }

    fn step(self, i: usize, last: usize, key: Key) -> Option<usize> {
        let (x, y) = self.position(i);
        let (across, down) = match self {
            Self::Uptime => (1, 0),
            Self::Hours => (1, 24),
            Self::Calendar(_) => (7, 1),
        };
        let next = match key {
            Key::Home => 0,
            Key::End => last,
            Key::ArrowUp if self == Self::Uptime => (i + 1).min(last),
            Key::ArrowDown if self == Self::Uptime => i.saturating_sub(1),
            Key::ArrowLeft if x > 0 && i >= across => i - across,
            Key::ArrowRight if i + across <= last && self.position(i + across).1 == y => i + across,
            Key::ArrowUp if y > 0 && i >= down => i - down,
            Key::ArrowDown if y < 6 && i + down <= last => i + down,
            Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => i,
            _ => return None,
        };
        Some(next)
    }
}

#[component]
fn History(
    title: String,
    subtitle: String,
    unit: String,
    time_zone: String,
    readings: Vec<Sample>,
    layout: Layout,
    initial_sample: Option<usize>,
    show_data: bool,
    disabled: bool,
    children: Element,
) -> Element {
    let rows = readings
        .iter()
        .map(|s| vec![s.time.clone(), s.value.clone()])
        .collect::<Vec<_>>();
    let class = if layout == Layout::Uptime {
        "ui-uptime"
    } else {
        "ui-heatmap"
    };
    rsx! {
        figure { class: "ui-chart {class}", aria_label: "{title}",
            figcaption { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
                span { class: "ui-data-caption", "{subtitle} · {time_zone}" }
            }
            HistoryPlot {
                name: "{title} in {time_zone}", readings, layout, initial_sample, disabled,
                unit: if layout == Layout::Uptime { String::new() } else { unit.clone() }
            }
            {children}
            SampleTable {
                caption: "{title} · {subtitle}", headers: vec![format!("Time ({time_zone})"), unit],
                rows, show_data,
            }
        }
    }
}

// Keep pointer updates local to the plot so the full data table stays mounted.
#[component]
fn HistoryPlot(
    name: String,
    unit: String,
    readings: Vec<Sample>,
    layout: Layout,
    initial_sample: Option<usize>,
    disabled: bool,
) -> Element {
    let mut selected =
        use_signal(|| initial_sample.and_then(|i| readings.get(i).map(|s| s.time.clone())));
    let mut visible = use_signal(|| selected.peek().is_some());
    let mut focused = use_signal(|| false);
    let last = readings.len() - 1;
    let index = readings
        .iter()
        .position(|sample| Some(&sample.time) == selected.read().as_ref())
        .unwrap_or(last);
    let current = &readings[index];
    let shown = visible() && !disabled;
    let suffix = if current.mark == "No sample" || unit.is_empty() {
        String::new()
    } else {
        format!(" {unit}")
    };
    let text = format!("{} · {}{suffix}", current.time, current.value);
    let (columns, mark) = match layout {
        Layout::Uptime => (WINDOW, "ui-uptime-mark"),
        Layout::Hours => (24, "ui-heat-mark"),
        Layout::Calendar(offset) => ((readings.len() + offset).div_ceil(7), "ui-heat-mark"),
    };
    let mut inspect = move |time: &str| {
        if !disabled {
            selected.set(Some(time.to_owned()));
            visible.set(true);
        }
    };
    let focus_time = current.time.clone();
    let times: Vec<_> = readings.iter().map(|s| s.time.clone()).collect();
    let tooltip = format!("ui-history-tip-{}", dioxus::core::current_scope_id().0);
    rsx! {
        div { class: "ui-history",
            onpointerleave: move |_| if !focused() { visible.set(false); },
            if layout != Layout::Uptime {
                div { class: "ui-history-days ui-sample-axis", aria_hidden: "true",
                    for day in DAYS { span { "{day}" } }
                }
            }
            div {
                class: "ui-history-plot",
                role: "slider", tabindex: if disabled { "-1" } else { "0" },
                aria_label: "{name}", aria_disabled: "{disabled}",
                aria_valuemin: "0", aria_valuemax: "{last}", aria_valuenow: "{index}",
                aria_valuetext: "{text}", aria_describedby: shown.then(|| tooltip.clone()),
                onfocus: move |_| {
                    focused.set(true);
                    // A pointer press may have selected a slot before focus arrived.
                    if selected.peek().is_none() {
                        inspect(&focus_time);
                    }
                    visible.set(true);
                },
                onblur: move |_| { focused.set(false); visible.set(false); },
                onkeydown: move |event| {
                    if disabled || !event.default_action_enabled() || event.is_composing() || !event.modifiers().is_empty() {
                        return;
                    }
                    if let Some(next) = layout.step(index, last, event.key()) {
                        inspect(&times[next]);
                    } else if event.key() == Key::Escape && shown {
                        visible.set(false);
                    } else {
                        return;
                    }
                    event.prevent_default();
                    event.stop_propagation();
                },
                ..vec![Attribute::new("--history-columns", columns.to_string(), Some("style"), false)],
                for (i, sample) in readings.iter().enumerate() {
                    span {
                        key: "{i}", class: "{mark}", "data-mark": sample.mark,
                        "data-current": "{shown && i == index}", aria_hidden: "true",
                        grid_column: "{layout.position(i).0 + 1}", grid_row: "{layout.position(i).1 + 1}",
                        onpointerenter: { let time = sample.time.clone(); move |_| inspect(&time) },
                        onpointerdown: { let time = sample.time.clone(); move |_| inspect(&time) },
                    }
                }
            }
            div { class: "ui-sample-axis ui-history-range", aria_hidden: "true",
                if layout == Layout::Hours {
                    span { "00:00" } span { "12:00" } span { "23:00" }
                } else {
                    span { "{readings[0].time}" }
                    if last > 0 { span { "{readings[last].time}" } }
                }
            }
            if shown {
                div { class: "ui-chart-readout", role: "tooltip", id: "{tooltip}", "{text}" }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-history {
    display:grid; gap:var(--space-2); grid-template-columns:minmax(0,1fr);
    --history-gap:clamp(1px,0.3cqi,3px); direction:ltr
}
.ui-heatmap .ui-history {grid-template-columns:max-content minmax(0,1fr)}
.ui-history-plot,.ui-history-days {display:grid; gap:var(--history-gap); min-block-size:var(--size-lg)}
.ui-history-plot {
    grid-template-columns:repeat(var(--history-columns), minmax(0,1fr));
    column-gap:min(var(--history-gap),calc(40% / var(--history-columns)))
}
.ui-heatmap :is(.ui-history-plot,.ui-history-days) {grid-template-rows:repeat(7,minmax(1.25rem,1fr))}
.ui-history-days {align-items:center}
.ui-history-range {grid-column:-2/-1}
.ui-history-range span:last-child {text-align:end}
.ui-history .ui-chart-readout {grid-column:1/-1}
.ui-history-plot:not([aria-disabled=true]) {cursor:crosshair}
.ui-history-plot[aria-disabled=true] {pointer-events:none}
.ui-preview-focus .ui-history-plot {outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)}
.ui-history-plot [data-current=true] {outline:var(--stroke-strong) solid var(--text); z-index:1}
.ui-history-plot:active [data-current=true],.ui-preview-press .ui-history-plot [data-current=true] {outline-color:var(--focus)}
.ui-history-plot:hover [data-current=true],.ui-preview-hover .ui-history-plot [data-current=true] {outline-offset:var(--stroke-hairline)}
.ui-uptime-mark,.ui-heat-mark {position:relative; display:block}
.ui-legend-item .ui-uptime-mark,.ui-heat-key .ui-heat-mark {inline-size:1rem; block-size:1rem; flex:none}
.ui-uptime-mark::before,.ui-heat-mark::before {
    content:""; position:absolute; inset:auto 0 0; background:var(--history-ink,var(--series-1)); block-size:100%
}
.ui-uptime-mark[data-mark=Operational] {--history-ink:var(--series-2)}
.ui-uptime-mark[data-mark=Degraded]::before {--history-ink:var(--series-3); block-size:68%}
.ui-uptime-mark[data-mark=Outage]::before {--history-ink:var(--series-5); block-size:33%}
.ui-uptime-mark[data-mark=Maintenance]::before {inset-block:0 auto; block-size:50%}
.ui-heat-mark {
    background:color-mix(in srgb,var(--series-1) var(--heat,0%),var(--surface));
    border-block-end:var(--stroke-strong) solid var(--surface)
}
.ui-heat-mark[data-mark="0"] {border:var(--stroke-hairline) solid var(--edge)}
.ui-heat-mark[data-mark="1"] {--heat:25%}
.ui-heat-mark[data-mark="2"] {--heat:50%}
.ui-heat-mark[data-mark="3"] {--heat:75%}
.ui-heat-mark[data-mark="4"] {--heat:100%}
.ui-heat-mark::before {inline-size:var(--heat,0%); block-size:var(--stroke-strong); inset-block-end:calc(-1 * var(--stroke-strong))}
.ui-heat-key .ui-legend-item {margin-inline-start:var(--space-2)}
:is(.ui-uptime-mark,.ui-heat-mark)[data-mark="No sample"]::before {
    inline-size:100%; block-size:100%; inset-block-end:0;
    background:repeating-linear-gradient(135deg,var(--edge) 0 2px,transparent 2px 5px)
}
@container ui-chart (width < 17rem) {
    .ui-history-range span:nth-child(2):not(:last-child) {display:none}
}
@media (forced-colors:active) {
    .ui-uptime-mark::before,.ui-heat-mark::before {
        forced-color-adjust:none; background:CanvasText; --edge:GrayText
    }
    .ui-history-plot [data-current=true] {outline-color:Highlight}
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn HistoryGallery() -> Element {
    let hourly = (0..WINDOW)
        .map(|i| UptimeSample {
            time: format!("Jun {} {:02}:00", 1 + i / 24, i % 24),
            status: match i {
                2..=4 => UptimeStatus::NoSample,
                11 | 49..=51 => UptimeStatus::Degraded,
                12 => UptimeStatus::Outage,
                72..=73 => UptimeStatus::Maintenance,
                _ => UptimeStatus::Operational,
            },
        })
        .collect::<Vec<_>>();
    let daily = hourly
        .iter()
        .enumerate()
        .map(|(i, s)| UptimeSample {
            time: match i {
                0..=29 => format!("Apr {}", i + 1),
                30..=60 => format!("May {}", i - 29),
                _ => format!("Jun {}", i - 60),
            },
            status: s.status,
        })
        .collect::<Vec<_>>();
    let hours = (0_u64..168)
        .map(|i| {
            let baseline = if i / 24 >= 5 { 160 } else { 40 };
            let activity = 18_u64.abs_diff(i % 24).min(12);
            (i != 52).then_some(baseline + (12 - activity).pow(2) * 5 + i * 7 % 49)
        })
        .collect::<Vec<_>>();
    let days = daily
        .iter()
        .enumerate()
        .map(|(i, s)| {
            (
                s.time.clone(),
                (s.status != UptimeStatus::NoSample).then_some((i as u64 * 79) % 320),
            )
        })
        .collect();
    rsx! {
        h3 { "Availability and activity" }
        div { class: "ui-network-pair",
            UptimeBar { title: "Lobby uptime", time_zone: "UTC", samples: daily }
            div { class: "ui-preview-hover",
                UptimeBar { title: "Proxy uptime", time_zone: "UTC", samples: hourly,
                    interval: UptimeInterval::Hourly, initial_sample: 12 }
            }
            div { class: "ui-preview-focus",
                Heatmap { title: "Players by hour", unit: "players", time_zone: "UTC",
                    data: HeatmapData::ByHour(hours), initial_sample: 138 }
            }
            div { class: "ui-preview-press",
                Heatmap { title: "Daily joins", unit: "joins", time_zone: "UTC",
                    data: HeatmapData::Calendar { first_weekday: 2, days }, initial_sample: 66 }
            }
        }
        details { class: "ui-chart-data",
            summary { "History states" }
            div { class: "ui-network-pair",
                UptimeBar { title: "Disabled inspection", time_zone: "UTC", disabled: true,
                    samples: vec![UptimeSample { time: "Jun 4".into(), status: UptimeStatus::Maintenance }] }
                Heatmap { title: "Disabled inspection", unit: "joins", time_zone: "UTC", disabled: true,
                    data: HeatmapData::Calendar { first_weekday: 0,
                        days: (1..=28).map(|d| (format!("Jun {d}"), Some(d * 10))).collect() } }
                UptimeBar { title: "New lobby", time_zone: "UTC", samples: vec![] }
                Heatmap { title: "New queue", unit: "players", time_zone: "UTC", data: HeatmapData::ByHour(vec![]) }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus::ssr::render_element;

    #[test]
    fn uptime_reserves_ninety_slots_and_reports_missing_intervals() {
        let html = render_element(rsx! {
            UptimeBar { title: "Service history", time_zone: "UTC", interval: UptimeInterval::Hourly,
                samples: vec![UptimeSample { time: "15:00".into(), status: UptimeStatus::Outage }],
                initial_sample: 89, show_data: true }
        });
        assert_eq!(html.matches("data-current=").count(), 90);
        for expected in [
            "role=\"slider\"",
            "aria-valuemax=\"89\"",
            "aria-valuetext=\"15:00 · Outage\"",
            "role=\"tooltip\"",
            "89 hours before latest",
            "No sample",
            "Time (UTC)",
            "class=\"ui-samples\"",
            "scope=\"row\"",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn heat_levels_include_gaps_zero_and_the_largest_counter() {
        assert_eq!(heat_level(None, 0), "No sample");
        assert_eq!(heat_level(Some(0), 0), "0");
        assert_eq!(heat_level(Some(25), 100), "1");
        assert_eq!(heat_level(Some(26), 100), "2");
        assert_eq!(heat_level(Some(u64::MAX), u64::MAX), "4");
        let html = render_element(rsx! {
            Heatmap { title: "Activity", unit: "visits", time_zone: "UTC",
                data: HeatmapData::Calendar { first_weekday: 6, days: vec![
                    ("Dec 6".into(), None), ("Dec 7".into(), Some(0)), ("Dec 8".into(), Some(1264)),
                ] }, initial_sample: 2 }
        });
        let compact = html.replace(' ', "");
        assert!(compact.contains("grid-column:1;grid-row:7"));
        assert!(compact.contains("grid-column:2;grid-row:1"));
        assert!(html.contains("aria-valuetext=\"Dec 8 · 1,264 visits\""));
        assert!(html.contains("No sample"));
        assert!(html.contains(">0</td>"));
    }

    #[test]
    fn navigation_respects_week_boundaries_and_partial_weeks() {
        let calendar = Layout::Calendar(2);
        assert_eq!(calendar.step(0, 9, Key::ArrowUp), Some(0));
        assert_eq!(calendar.step(0, 9, Key::ArrowRight), Some(7));
        assert_eq!(calendar.step(5, 9, Key::ArrowLeft), Some(5));
        assert_eq!(calendar.step(4, 9, Key::ArrowDown), Some(4));
        assert_eq!(Layout::Hours.step(23, 167, Key::ArrowRight), Some(23));
        assert_eq!(Layout::Hours.step(24, 167, Key::ArrowLeft), Some(24));
        assert_eq!(Layout::Hours.step(23, 167, Key::ArrowDown), Some(47));
        assert_eq!(Layout::Uptime.step(89, 89, Key::ArrowUp), Some(89));
    }

    #[test]
    fn empty_incomplete_and_disabled_histories_have_safe_fallbacks() {
        let html = render_element(rsx! {
            UptimeBar { title: "Lobby", time_zone: "UTC", samples: vec![] }
            Heatmap { title: "Activity", unit: "visits", time_zone: "UTC",
                data: HeatmapData::ByHour(vec![None]) }
            Heatmap { title: "Joins", unit: "visits", time_zone: "UTC",
                data: HeatmapData::ByHour(vec![None; 168]), disabled: true, initial_sample: 1 }
        });
        assert!(html.contains("No uptime samples"));
        assert!(html.contains("168 hourly samples"));
        assert_eq!(html.matches("role=\"slider\"").count(), 1);
        assert!(html.contains("aria-disabled=\"true\""));
        assert!(!html.contains("role=\"tooltip\""));
    }
}
