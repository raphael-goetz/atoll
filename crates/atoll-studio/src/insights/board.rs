//! Aggregate views. A missing duration is distinct from a wait of zero seconds.

use atoll_types::insights::{Activity, Oversight, Range, Timing};
use atoll_ui::{
    Card, Chart, ChartSeries, EmptyKind, EmptyState, Reading, SeriesSlot, StatTile, format_number,
};
use dioxus::prelude::*;

use super::{CaseDisclosure, Period};
use crate::overview::duration;

fn players(data: &Activity, period: Period) -> Element {
    let hourly = period.range == Range::Hours24;
    let pattern = if hourly { "%d %b %H:%M" } else { "%d %b" };
    let unit = if hourly { "Hourly" } else { "Daily" };
    let timestamps: Vec<_> = data
        .players
        .iter()
        .map(|p| p.start.into_jiff().strftime(pattern).to_string())
        .collect();
    let mut series = vec![ChartSeries {
        name: "Peak online".into(),
        slot: SeriesSlot::Circle,
        values: data.players.iter().map(|p| Some(p.peak as f64)).collect(),
    }];
    if !hourly {
        series.push(ChartSeries {
            name: "Unique arrivals (estimate)".into(),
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
            EmptyState { kind: EmptyKind::NoMatches, compact: true,
                title: "No player activity in {period.label}",
                guidance: "Choose a longer range or check another group." }
        };
    }
    rsx! {
        Chart { title: "Players over time", period: "{period.label} · {unit}",
            unit: "players", time_zone: "UTC", timestamps, series }
    }
}

fn player_count(n: Option<u64>, context: &str) -> Reading {
    Reading::Available {
        value: n.map_or_else(|| "No sample".into(), format_number),
        unit: match n {
            Some(1) => "player",
            Some(_) => "players",
            None => "",
        }
        .into(),
        comparison: context.into(),
        samples: vec![],
    }
}

fn row(label: &str, value: String) -> Element {
    rsx! {
        div {
            dt { "{label}" }
            dd { "{value}" }
        }
    }
}

fn elapsed(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| "No sample".into(), duration)
}

fn timing(label: &str, measure: &str, data: &Timing) -> Element {
    let count = format_number(data.samples);
    rsx! {
        {row(label, count)}
        {row(&format!("Median {measure}"), elapsed(data.median_seconds))}
        {row(&format!("90th percentile · {measure}"), elapsed(data.p90_seconds))}
    }
}

pub(super) fn activity(data: &Activity, period: Period, cases: bool) -> Element {
    let today = data.unique.last().map(|day| day.estimated);
    rsx! {
        div { class: "studio-metrics",
            StatTile { label: "Online now", reading: player_count(Some(data.online), "At last update") }
            StatTile { label: "Peak online", reading: player_count(Some(data.peak), period.label) }
            StatTile { label: "Unique arrivals today", reading: player_count(today, "Estimate since midnight UTC") }
        }
        {players(data, period)}
        div { class: "insights-panels",
            Card { title: "Queue waits · {period.label}",
                dl { class: "insights-values",
                    {timing("Admitted tickets", "wait", &data.queue)}
                    {row("Abandoned tickets", format_number(data.abandoned))}
                }
            }
            Card { title: "Support · {period.label}",
                p { class: "ui-caption", "Entire network" }
                dl { class: "insights-values",
                    {timing("First replies", "time to first reply", &data.first_reply)}
                    {timing("Resolutions", "time to resolution", &data.resolution)}
                }
            }
        }
        p { class: "ui-caption", "Wait and support times are estimates. No sample means no recorded duration." }
        Card { title: "Unresolved cases now",
            div { class: "ui-stack",
                p { class: "ui-caption", "Entire network · Open and claimed cases, including older cases" }
                dl { class: "insights-values",
                    {row("Unresolved cases", format_number(data.unresolved))}
                    {row("Oldest case", elapsed(data.oldest_seconds))}
                }
                if cases && data.unresolved > 0 {
                    CaseDisclosure { key: "{data.as_of}" }
                }
            }
        }
    }
}

pub(super) fn oversight(data: &Oversight, period: Period) -> Element {
    rsx! {
        section { class: "ui-stack", aria_label: "Oversight",
            h2 { "Oversight" }
            p { class: "ui-caption", "Entire network · {period.label} · Retained events" }
            div { class: "insights-panels",
                Card { title: "Reports and actions",
                    dl { class: "insights-values",
                        {row("Repeat reports", format_number(data.repeat_reports))}
                        {row("Reversed sanctions", format_number(data.reversals))}
                        {row("Explicit chat filter overrides", format_number(data.filter_overrides))}
                        {row("Failed deliveries", format_number(data.delivery_failures))}
                        {row("Authorized economy adjustments", format_number(data.economy_adjustments))}
                    }
                    if data.economy_adjustments == 0 {
                        p { class: "ui-caption", "Atoll has no built-in economy ledger." }
                    }
                }
                Card { title: "Appeal outcomes",
                    dl { class: "insights-values",
                        {row("Sanctions upheld", format_number(data.upheld))}
                        {row("Sanctions reduced", format_number(data.reduced))}
                        {row("Sanctions lifted", format_number(data.lifted))}
                    }
                }
            }
        }
    }
}
