//! Charts for activity and completed waits. The API returns one histogram
//! summary per period, so compare durations rather than inventing time points.

use atoll_types::insights::{Activity, Coverage, Oversight, OversightReport, Range, Timing};
use atoll_ui::{
    Chart, ChartSeries, SeriesSlot, format_number,
    page::{Ago, Details},
};
use dioxus::prelude::*;

use super::{CaseDisclosure, Period, local_stamp};

pub(super) fn summary(data: &Activity) -> String {
    let peak = format_number(data.peak);
    let online = match data.online {
        0 if data.peak == 0 => return "Nobody played during this time.".into(),
        0 => "Nobody is online".into(),
        1 => "1 player is online".into(),
        n => format!("{} players are online", format_number(n)),
    };
    if data.online == data.peak {
        format!("{online}, matching the peak.")
    } else {
        format!("{online}, down from a peak of {peak}.")
    }
}

fn window(coverage: Coverage) -> Element {
    rsx! {
        if coverage.from > coverage.requested_from {
            p { class: "ui-caption",
                if coverage.from == coverage.counted_since {
                    "Counting began "
                } else {
                    "The first available figures are from "
                }
                Ago { at: coverage.from.to_string() }
                "."
            }
        }
    }
}

fn collection(period: Period, coverage: Coverage) -> Element {
    rsx! {
        p { class: "ui-caption",
            if coverage.from <= coverage.requested_from || coverage.from != coverage.counted_since {
                "Counting began "
                Ago { at: coverage.counted_since.to_string() }
                ". "
            }
            "Last updated "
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
        name: "Peak players".into(),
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
    let solo_line = series.len() == 1 && timestamps.len() > 1;
    rsx! {
        div { "data-solo-line": solo_line,
            Chart { title: "When do people play?", period: "{unit} for {period.label}",
                unit: "players", time_zone, timestamps, series }
        }
    }
}

fn elapsed(seconds: u64) -> String {
    fn amount(n: u64, unit: &str) -> String {
        let plural = if n == 1 { "" } else { "s" };
        format!("{} {unit}{plural}", format_number(n))
    }
    // Never round a histogram upper bound down when dropping smaller units.
    let (total, divisor, large, small) = match seconds {
        86_400.. => (seconds.div_ceil(3600), 24, "day", "hour"),
        3600.. => (seconds.div_ceil(60), 60, "hour", "minute"),
        60.. => (seconds, 60, "minute", "second"),
        _ => return amount(seconds, "second"),
    };
    let mut time = amount(total / divisor, large);
    if !total.is_multiple_of(divisor) {
        time.push(' ');
        time.push_str(&amount(total % divisor, small));
    }
    time
}

fn wait_bar(who: &str, seconds: u64, longest: u64) -> Element {
    let sentence = if seconds == 0 {
        format!("{who} got in immediately.")
    } else {
        format!("{who} got in within {}.", elapsed(seconds))
    };
    let width = seconds as f64 * 100.0 / longest.max(1) as f64;
    rsx! {
        div { class: "trends-wait",
            p { "{sentence}" }
            if longest > 0 {
                div { class: "trends-track", aria_hidden: "true",
                    span { style: "inline-size:{width}%" }
                }
            }
        }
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
                            for (label, sample) in [("Half of them", data.median_seconds), ("9 in 10", data.p90_seconds)] {
                                if let Some(seconds) = sample {
                                    if chart {
                                        {wait_bar(label, seconds, longest)}
                                    } else {
                                        span { "{label} within {elapsed(seconds)}" }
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

pub(super) fn activity(data: &Activity, period: Period) -> Element {
    let admissions = match (data.queue.samples, data.abandoned) {
        (0, n) => format!("{} left while waiting.", format_number(n)),
        (n, 0) => format!("{} got in.", format_number(n)),
        (n, lost) => format!(
            "{} got in, {} left while waiting.",
            format_number(n),
            format_number(lost)
        ),
    };
    rsx! {
        section { class: "trends-section", aria_label: "Player activity",
            {players(data, period)}
            {window(data.coverage)}
        }
        if data.queue.samples > 0 || data.abandoned > 0 {
            {waits("trends-joining", "How long do they wait?", &admissions, &[("To join", data.queue)], true)}
        }
    }
}

pub(super) fn more(data: &Activity, period: Period, cases: bool) -> Element {
    rsx! {
        Details { label: "About these figures", remember: "trends-coverage",
            if let Some(day) = data.unique.last() {
                p {
                    "About {format_number(day.estimated)} "
                    if day.estimated == 1 { "player since " } else { "players since " }
                    if day.start < data.coverage.counted_since {
                        "counting began."
                    } else {
                        "midnight UTC."
                    }
                }
            }
            {collection(period, data.coverage)}
        }
        if data.first_reply.samples > 0 || data.resolution.samples > 0 {
            Details { label: "Support times", remember: "trends-replies",
                {waits("trends-support", "How quickly does support help?", "Entire network", &[
                    ("First reply", data.first_reply),
                    ("Conversation closed", data.resolution),
                ], false)}
            }
        }
        if data.unresolved > 0 {
            section { class: "trends-section", aria_label: "Unresolved cases",
                h2 { "Unresolved cases now" }
                p {
                    "{format_number(data.unresolved)} open or claimed across the network"
                    if let Some(seconds) = data.oldest_seconds {
                        " · Oldest case open for {elapsed(seconds)}"
                    }
                }
                if cases {
                    CaseDisclosure { updated: data.coverage.as_of }
                }
            }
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
        Details { label: "Staff decisions", remember: "trends-staff",
            p { class: "ui-caption", "Entire network · {period.label}" }
            if *data == Oversight::default() {
                p { "No appeals decided or exceptions recorded in this period." }
                Details { label: "Show the numbers", remember: "trends-decisions",
                    {decisions(data)}
                }
            } else {
                {decisions(data)}
            }
            {window(report.coverage)}
            {collection(period, report.coverage)}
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
    assert_eq!(elapsed(90), "1 minute 30 seconds");
    assert_eq!(elapsed(3601), "1 hour 1 minute");
    assert_eq!(elapsed(7199), "2 hours");
    assert_eq!(elapsed(86_400), "1 day");
    assert_eq!(elapsed(2_592_001), "30 days 1 hour");
}
