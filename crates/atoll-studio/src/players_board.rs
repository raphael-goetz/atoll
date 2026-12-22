//! Players dashboard: known, online and recently active players of the
//! network, from `player.summary`. Numbers only; names and references never
//! reach this page.

use atoll_types::{NetworkId, OperationDescriptor};
use atoll_ui::{
    Alert, AlertTone, Card, Chart, ChartKind, ChartSeries, Destination, EmptyKind, EmptyState,
    Glyph, SeriesSlot, Spinner, StatTile, format_number,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    Route,
    instances::{failure, read},
    overview::reading,
    workspace::Session,
};

const SUMMARY: &str = "player.summary";

/// Totals as returned by `player.summary`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Summary {
    known: u64,
    online: u64,
    sessions_24h: u64,
    active_24h: u64,
    hourly_starts: Vec<u64>,
}

/// Add the players destination when the caller can read player totals.
pub(crate) fn navigation(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
    links: &mut Vec<Destination>,
) {
    if network.is_some() && catalog.iter().any(|op| op.name == SUMMARY) {
        links.insert(
            links.len().saturating_sub(1),
            Destination {
                name: "Players".into(),
                href: Route::PlayerStats {
                    network: network.map(|id| id.to_string()),
                }
                .to_string(),
                icon: Glyph::Players,
                count: None,
            },
        );
    }
}

/// Studio route component.
#[component]
pub(crate) fn PlayerStats(network: Option<String>) -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to see its players." }
        };
    }
    if !session.catalog.read().iter().any(|op| op.name == SUMMARY) {
        return rsx! {
            EmptyState { title: "Player dashboard unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for player read access." }
        };
    }
    let client = session.client;
    let summary =
        use_resource(move || async move { read::<Summary>(&client(), SUMMARY, &json!({})).await });
    match &*summary.read() {
        None => rsx! { Spinner { label: "Counting players…" } },
        Some(Err(error)) => rsx! {
            Alert { title: "Player counts unavailable", tone: AlertTone::Warning, body: failure(error) }
        },
        Some(Ok(summary)) => board(summary),
    }
}

/// The board for known totals. Pure, so it renders on the server in tests.
pub(crate) fn board(s: &Summary) -> Element {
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
        div { class: "ui-stack studio-players",
            Card { title: "Players",
                div { class: "studio-metrics",
                    StatTile { label: "Online now", reading: reading(format_number(s.online), "Live sessions") }
                    StatTile { label: "Active in 24 hours", reading: reading(format_number(s.active_24h), "Distinct players") }
                    StatTile { label: "Sessions in 24 hours", reading: reading(format_number(s.sessions_24h), "Including ended sessions") }
                    StatTile { label: "Known players", reading: reading(format_number(s.known), "Profiles in this network") }
                }
            }
            Chart { title: "Session starts per hour", period: "Last 24 hours".to_string(),
                unit: "sessions".to_string(), time_zone: "UTC".to_string(), kind: ChartKind::Bar,
                show_data: true, timestamps, series }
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
