//! Less common display preferences and network-wide figures.
use super::Session;
use crate::instances::read;
use atoll_ui::{
    Button, ButtonVariant, Chart, ChartKind, ChartSeries, Choice, Select, SeriesSlot, format_number,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

const SUMMARY: &str = "player.summary";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
struct Summary {
    known: u64,
    online: u64,
    sessions_24h: u64,
    active_24h: u64,
    hourly_starts: Vec<u64>,
}

#[component]
pub(super) fn Sort(mut order: Signal<usize>) -> Element {
    let options = [
        "Name, A to Z",
        "Name, Z to A",
        "Server, A to Z",
        "Server, Z to A",
        "Earliest join first",
        "Latest join first",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, label)| Choice::new(i.to_string(), label))
    .collect();
    rsx! {
        Select { id: "players-order", label: "Sort online players", value: order().to_string(),
            options, on_select: move |value: String| {
                if let Ok(index @ 0..=5) = value.parse::<usize>() {
                    atoll_ui::preferences::write("sort", "player-directory", index);
                    order.set(index);
                }
            }
        }
    }
}

#[component]
pub(super) fn Activity() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let allowed = crate::staff::use_allowed(SUMMARY);
    let (mut summary, delay) = crate::staff::refresh::use_kept(move || async move {
        if !allowed() {
            return Ok(Summary::default());
        }
        read::<Summary>(&client(), SUMMARY, &json!({})).await
    });
    match &*summary.read() {
        Some(Err(_)) => {
            rsx! { Button { label: "Try loading figures again", variant: ButtonVariant::Ghost,
            on_press: move |_| summary.restart() } }
        }
        Some(Ok(data)) if data.known > 0 => {
            rsx! { {crate::staff::refresh::warning(delay, "player totals")} {board(data)} }
        }
        _ => rsx! {},
    }
}

/// The board for known totals. Pure, so it renders on the server in tests.
fn board(s: &Summary) -> Element {
    let hours = s.hourly_starts.len();
    let timestamps: Vec<String> = (0..hours)
        .map(|i| match hours - i {
            1 => "This hour".to_owned(),
            n => format!("{} h ago", n - 1),
        })
        .collect();
    let series = vec![ChartSeries {
        slot: SeriesSlot::Circle,
        name: "Session starts".into(),
        values: s.hourly_starts.iter().map(|&n| Some(n as f64)).collect(),
    }];
    rsx! {
        div {
            dl { class: "players-figures",
                for (title, count) in [("Known players", s.known), ("Online now", s.online),
                    ("Active in 24 hours", s.active_24h), ("Sessions in 24 hours", s.sessions_24h)] {
                    div { dt { "{title}" } dd { "{format_number(count)}" } }
                }
            }
            if s.sessions_24h > 0 {
            Chart { title: "Session starts per hour", period: "Last 24 hours".to_string(),
                unit: "sessions".to_string(), time_zone: "Local time".to_string(), kind: ChartKind::Bar,
                show_data: true, timestamps, series }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn board_renders_known_totals() {
        let mut hourly = vec![0; 24];
        hourly[23] = 4;
        hourly[0] = 2;
        let summary: Summary = serde_json::from_value(json!({
            "known": 1250, "online": 37, "sessions_24h": 6, "active_24h": 5,
            "hourly_starts": hourly
        }))
        .unwrap();
        let html = dioxus::ssr::render_element(board(&summary));
        for expected in [
            "Online now",
            ">37<",
            "Active in 24 hours",
            ">5<",
            ">6<",
            "1,250",
            "Session starts per hour",
            "This hour",
            "23 h ago",
        ] {
            assert!(html.contains(expected), "{expected} missing in {html}");
        }
    }
}
