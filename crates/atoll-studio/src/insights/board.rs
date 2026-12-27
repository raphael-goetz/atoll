//! Charts for activity and completed waits. The API returns one histogram
//! summary per period, so compare durations rather than inventing time points.

use atoll_types::insights::{Activity, Coverage, Oversight, OversightReport, Range, Timing};
use atoll_ui::{
    Chart, ChartSeries, SeriesSlot, format_number,
    page::{Ago, Details},
};
use dioxus::prelude::*;

use super::{CaseDisclosure, Period, local_stamp};
use crate::overview::duration;

fn window(period: Period, coverage: Coverage) -> Element {
    rsx! {
        p { class: "ui-caption",
            if coverage.from > coverage.requested_from {
                "Only part of the last {period.label} is available, starting "
                Ago { at: coverage.from.to_string() }
                ". "
            }
            if coverage.counted_since != coverage.from || coverage.from == coverage.requested_from {
                "Counting began "
                Ago { at: coverage.counted_since.to_string() }
                ". "
            }
            "Figures collected "
            Ago { at: coverage.as_of.to_string() }
            if period.range == Range::Hours24 {
                ", including this hour so far."
            } else {
                ", including today so far."
            }
        }
    }
}

// Daily counts are defined by UTC midnight. An hourly point is an instant,
// so show it on the local clock unless two labels coincide when clocks go
// back. The plot needs a distinct label for each keyboard and pointer target.
fn axis(data: &Activity, hourly: bool) -> (Vec<String>, &'static str) {
    if hourly && cfg!(target_arch = "wasm32") {
        let local: Vec<_> = data
            .players
            .iter()
            .map(|p| local_stamp(p.start, "%d %b %H:%M"))
            .collect();
        if local
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == local.len()
        {
            return (local, "local time");
        }
    }
    let pattern = if hourly { "%d %b %H:%M" } else { "%d %b" };
    let stamps = data
        .players
        .iter()
        .map(|p| p.start.into_jiff().strftime(pattern).to_string())
        .collect();
    (stamps, "UTC")
}

fn players(data: &Activity, period: Period) -> Element {
    let hourly = period.range == Range::Hours24;
    let (timestamps, time_zone) = axis(data, hourly);
    let mut series = vec![ChartSeries {
        name: "Peak online".into(),
        slot: SeriesSlot::Circle,
        values: data.players.iter().map(|p| Some(p.peak as f64)).collect(),
    }];
    if !hourly && !data.unique.is_empty() {
        series.push(ChartSeries {
            name: "Unique players (estimate)".into(),
            slot: SeriesSlot::Square,
            values: data
                .players
                .iter()
                .map(|point| {
                    data.unique
                        .iter()
                        .find(|day| day.start == point.start)
                        .map(|day| day.estimated as f64)
                })
                .collect(),
        });
    }
    if !series
        .iter()
        .flat_map(|line| line.values.iter().flatten())
        .any(|n| *n > 0.0)
    {
        return rsx! {
            h3 { "When do people play?" }
            p { "No player activity in this period. Try a longer range or another server." }
        };
    }
    let unit = if hourly { "Hourly" } else { "Daily" };
    rsx! {
        Chart { title: "When do people play?", period: "{period.label} · {unit}",
            unit: "players", time_zone, timestamps, series }
    }
}

fn elapsed(seconds: Option<u64>) -> String {
    // Preserve histogram upper bounds when dropping smaller units.
    match seconds {
        None => "No sample".into(),
        Some(s) if s >= 86_400 => {
            let hours = s.div_ceil(3600);
            format!("{}d {}h", format_number(hours / 24), hours % 24)
        }
        Some(s) if s >= 3600 => {
            let minutes = s.div_ceil(60);
            format!("{}h {}m", minutes / 60, minutes % 60)
        }
        Some(s) => duration(s),
    }
}

pub(super) fn bar(label: &str, value: u64, longest: u64, reading: String) -> Element {
    let width = value as f64 * 100.0 / longest.max(1) as f64;
    rsx! {
        div { class: "trends-bar",
            span { "{label}" }
            div { class: "trends-track", aria_hidden: "true",
                span { style: "inline-size:{width}%" }
            }
            strong { "{reading}" }
        }
    }
}

fn exact(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "No sample".into(), |n| format!("{}s", format_number(n)))
}

fn waits(
    preference: &'static str,
    title: &str,
    context: &str,
    times: &[(&str, Timing)],
    chart: bool,
) -> Element {
    let longest = times
        .iter()
        .flat_map(|(_, data)| [data.median_seconds, data.p90_seconds])
        .flatten()
        .max();
    rsx! {
        figure { class: "trends-waits", aria_label: "{title}",
            figcaption {
                h2 { "{title}" }
                p { class: "ui-caption", "{context}" }
            }
            if let Some(longest) = longest {
                for (name, data) in times {
                    if data.samples > 0 {
                        div { key: "{name}", class: "trends-measure",
                            if times.len() > 1 {
                                strong { "{name}" }
                            }
                            for (label, sample) in [("Half within", data.median_seconds), ("9 in 10 within", data.p90_seconds)] {
                                if let Some(seconds) = sample {
                                    if chart {
                                        {bar(label, seconds, longest, elapsed(sample))}
                                    } else {
                                        span { "{label} {elapsed(sample)}" }
                                    }
                                }
                            }
                        }
                    }
                }
                Details { label: "Show the numbers", remember: preference,
                    div { role: "region", aria_label: "{title} estimates", tabindex: "0", class: "ui-data-scroll",
                        table { class: "ui-samples",
                            caption { "Estimated times, rounded up. Only completed waits count." }
                            thead { tr {
                                th { scope: "col", "Wait" }
                                th { scope: "col", "Count" }
                                th { scope: "col", "Median" }
                                th { scope: "col", "90th percentile" }
                            } }
                            tbody {
                                for (name, data) in times {
                                    tr { key: "{name}",
                                        th { scope: "row", "{name}" }
                                        td { "{format_number(data.samples)}" }
                                        td { "{exact(data.median_seconds)}" }
                                        td { "{exact(data.p90_seconds)}" }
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

pub(super) fn activity(data: &Activity, period: Period, cases: bool) -> Element {
    let admissions = format!(
        "{} got in, {} left while waiting.",
        format_number(data.queue.samples),
        format_number(data.abandoned),
    );
    let queue = data.queue.samples > 0 || data.abandoned > 0;
    let support = data.first_reply.samples > 0 || data.resolution.samples > 0;
    rsx! {
        section { class: "trends-section", aria_label: "Player activity",
            p {
                "{format_number(data.online)} online now · Peak of {format_number(data.peak)}"
                if let Some(day) = data.unique.last() {
                    " · About {format_number(day.estimated)} "
                    if day.estimated == 1 { "player since " } else { "players since " }
                    if day.start < data.coverage.counted_since {
                        "counting began"
                    } else {
                        "midnight UTC"
                    }
                }
            }
            {players(data, period)}
            {window(period, data.coverage)}
        }
        if queue || support {
            div { class: "trends-columns",
                if queue {
                    {waits("trends-joining", "How long do they wait?", &admissions, &[("To join", data.queue)], true)}
                }
                if support {
                    {waits("trends-support", "How quickly does support help?", "Entire network", &[
                        ("First reply", data.first_reply),
                        ("Conversation closed", data.resolution),
                    ], !queue)}
                }
            }
        }
        if data.unresolved > 0 {
            section { class: "trends-section", aria_label: "Unresolved cases",
                h2 { "Unresolved cases now" }
                p {
                    "{format_number(data.unresolved)} open or claimed across the network"
                    if let Some(seconds) = data.oldest_seconds {
                        " · Oldest case open for {duration(seconds)}"
                    }
                }
                if cases {
                    CaseDisclosure { key: "{data.coverage.as_of}" }
                }
            }
        } else {
            p { class: "ui-caption", "No unresolved cases on this network." }
        }
    }
}

fn row(label: &str, value: u64) -> Element {
    rsx! {
        div {
            dt { "{label}" }
            dd { "{format_number(value)}" }
        }
    }
}

pub(super) fn oversight(report: &OversightReport, period: Period) -> Element {
    let data = &report.counts;
    rsx! {
        section { class: "trends-section", aria_label: "Staff decisions",
            h2 { "Staff decisions" }
            p { class: "ui-caption", "Entire network · {period.label}" }
            if *data == Oversight::default() {
                p { "No appeals decided or exceptions recorded in this period." }
                Details { label: "Show the numbers", remember: "trends-decisions",
                    {decisions(data)}
                }
            } else {
                {decisions(data)}
            }
            {window(period, report.coverage)}
        }
    }
}

fn decisions(data: &Oversight) -> Element {
    rsx! {
        div { class: "trends-columns",
            div {
                h3 { "Reports and actions" }
                dl { class: "trends-values",
                    {row("Repeat reports", data.repeat_reports)}
                    {row("Sanctions reversed", data.reversals)}
                    {row("Chat filter overrides", data.filter_overrides)}
                    {row("Failed deliveries", data.delivery_failures)}
                    {row("Approved economy adjustments", data.economy_adjustments)}
                }
                if data.economy_adjustments == 0 {
                    p { class: "ui-caption", "Atoll has no built-in economy ledger." }
                }
            }
            div {
                h3 { "Appeal outcomes" }
                dl { class: "trends-values",
                    {row("Sanctions upheld", data.upheld)}
                    {row("Sanctions reduced", data.reduced)}
                    {row("Sanctions lifted", data.lifted)}
                }
            }
        }
    }
}

#[test]
fn insights_durations_never_round_down() {
    assert_eq!(elapsed(Some(3601)), "1h 1m");
    assert_eq!(elapsed(Some(7199)), "2h 0m");
    assert_eq!(elapsed(Some(86_400)), "1d 0h");
    assert_eq!(elapsed(Some(2_592_001)), "30d 1h");
}
