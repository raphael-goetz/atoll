//! Support page: the inbox of live conversations ([inbox]) and a board of
//! counts, ages and outcomes. The board reads one aggregate operation that
//! returns numbers, never text or identities. With a `case`
//! parameter, as in the links of Discord notifications, the page also shows
//! that case’s assist annotations or the timeline for case readers without assist access. Accounts that may
//! manage the moderation staff directory ([staff]) also list and edit it here,
//! even without access to the cases themselves.

mod assist;
mod inbox;
pub(crate) use inbox::new_key;
mod staff;
mod timeline;

use atoll_ui::{
    Alert, AlertTone, Card, Chart, ChartKind, ChartSeries, EmptyKind, EmptyState, SeriesSlot,
    Spinner, StatTile, format_number,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    instances::{failure, read},
    overview::{duration, reading},
    workspace::Session,
};

/// Operation behind the board.
pub(crate) const SUMMARY: &str = "moderation.support.summary";

/// Totals as returned by `moderation.support.summary`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Summary {
    open: u64,
    claimed: u64,
    resolved: u64,
    high_priority: u64,
    oldest_unresolved_seconds: u64,
    median_unresolved_seconds: u64,
    median_resolution_seconds: u64,
    no_action: u64,
    sanctioned: u64,
    appeals_pending: u64,
    oldest_appeal_seconds: u64,
    appeals_upheld: u64,
    appeals_reduced: u64,
    appeals_lifted: u64,
    #[serde(default)]
    conversations: Conversations,
}

/// Totals of the live conversations.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Conversations {
    unassigned: u64,
    assigned: u64,
    ended: u64,
    oldest_waiting_seconds: u64,
    median_first_reply_seconds: u64,
    p90_first_reply_seconds: u64,
    median_resolution_seconds: u64,
    p90_resolution_seconds: u64,
}

/// Studio route component.
#[component]
pub(crate) fn Support(network: Option<String>, case: Option<String>) -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to see its support workload." }
        };
    }
    let allowed = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    let (counts, directory) = (allowed(SUMMARY), allowed(staff::LIST));
    let inbox = allowed(inbox::LIST);
    if !counts && !directory && !inbox {
        return rsx! {
            EmptyState { title: "Support dashboard unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for support or moderation read access." }
        };
    }
    rsx! {
        if inbox {
            inbox::Inbox {}
        }
        if counts {
            Board { case }
        }
        if directory {
            staff::StaffDirectory {}
        }
    }
}

/// Workload counts, and the assist annotations of a linked case.
#[component]
fn Board(case: Option<String>) -> Element {
    let client = use_context::<Session>().client;
    let summary =
        use_resource(move || async move { read::<Summary>(&client(), SUMMARY, &json!({})).await });
    match &*summary.read() {
        None => rsx! { Spinner { label: "Counting cases and appeals…" } },
        Some(Err(error)) => rsx! {
            Alert { title: "Support counts unavailable", tone: AlertTone::Warning, body: failure(error) }
        },
        Some(Ok(summary)) => rsx! {
            {board(summary)}
            if let Some(case) = case.filter(|c| c.starts_with("case_")) {
                assist::CaseAssist { key: "{case}", case }
            }
        },
    }
}

/// Page title in the shell.
pub(crate) fn title(route: &crate::Route) -> &'static str {
    match route {
        crate::Route::PlayerStats { .. } => "Players",
        _ => "Support",
    }
}

/// Add the support destination to the shell navigation when it is usable.
pub(crate) fn navigation(
    network: Option<atoll_types::NetworkId>,
    catalog: &[atoll_types::OperationDescriptor],
    links: &mut Vec<atoll_ui::Destination>,
) {
    if network.is_some()
        && catalog
            .iter()
            .any(|op| [SUMMARY, staff::LIST, inbox::LIST].contains(&op.name.as_str()))
    {
        links.insert(
            links.len().saturating_sub(1),
            atoll_ui::Destination {
                name: "Support".into(),
                href: crate::Route::Support {
                    network: network.map(|id| id.to_string()),
                    case: None,
                }
                .to_string(),
                icon: atoll_ui::Glyph::Shield,
                count: None,
            },
        );
    }
    crate::players_board::navigation(network, catalog, links);
}

fn age(seconds: u64, present: bool) -> String {
    if present {
        duration(seconds)
    } else {
        "—".into()
    }
}

/// The board for known totals. Pure, so it renders on the server in tests.
pub(crate) fn board(s: &Summary) -> Element {
    let unresolved = s.open + s.claimed;
    let closed = s.no_action + s.sanctioned;
    let decided = s.appeals_upheld + s.appeals_reduced + s.appeals_lifted;
    let outcomes = vec![
        ChartSeries {
            slot: SeriesSlot::Circle,
            name: "Cases".into(),
            values: vec![
                Some(s.no_action as f64),
                Some(s.sanctioned as f64),
                None,
                None,
                None,
            ],
        },
        ChartSeries {
            slot: SeriesSlot::Square,
            name: "Appeals".into(),
            values: vec![
                None,
                None,
                Some(s.appeals_upheld as f64),
                Some(s.appeals_reduced as f64),
                Some(s.appeals_lifted as f64),
            ],
        },
    ];
    let talks = &s.conversations;
    rsx! {
        div { class: "ui-stack studio-support",
            Card { title: "Support conversations",
                div { class: "studio-metrics",
                    StatTile { label: "Open", reading: reading(format_number(talks.unassigned + talks.assigned),
                        &format!("{} without an owner", format_number(talks.unassigned))) }
                    StatTile { label: "Longest wait", reading: reading(age(talks.oldest_waiting_seconds, talks.oldest_waiting_seconds > 0), "Players who wait for an answer") }
                    StatTile { label: "First reply", reading: reading(age(talks.median_first_reply_seconds, talks.median_first_reply_seconds > 0),
                        &format!("Half within this time, 90 percent within {}", age(talks.p90_first_reply_seconds, talks.p90_first_reply_seconds > 0))) }
                    StatTile { label: "Time to the end", reading: reading(age(talks.median_resolution_seconds, talks.median_resolution_seconds > 0),
                        &format!("Half within this time, 90 percent within {}", age(talks.p90_resolution_seconds, talks.p90_resolution_seconds > 0))) }
                    StatTile { label: "Resolved or closed", reading: reading(format_number(talks.ended), "Kept for the configured support period after the end") }
                }
            }
            Card { title: "Cases",
                div { class: "studio-metrics",
                    StatTile { label: "Unresolved", reading: reading(format_number(unresolved),
                        &format!("{} open · {} claimed", format_number(s.open), format_number(s.claimed))) }
                    StatTile { label: "High priority", reading: reading(format_number(s.high_priority), "Unresolved, three or more reporters") }
                    StatTile { label: "Oldest unresolved", reading: reading(age(s.oldest_unresolved_seconds, unresolved > 0), "Since the first report") }
                    StatTile { label: "Median unresolved age", reading: reading(age(s.median_unresolved_seconds, unresolved > 0), "Open and claimed cases") }
                    StatTile { label: "Median time to resolve", reading: reading(age(s.median_resolution_seconds, closed > 0), "Resolved cases") }
                    StatTile { label: "Resolved", reading: reading(format_number(s.resolved), "All time") }
                }
            }
            Card { title: "Appeals",
                div { class: "studio-metrics",
                    StatTile { label: "Pending", reading: reading(format_number(s.appeals_pending), "Waiting for an independent reviewer") }
                    StatTile { label: "Oldest pending", reading: reading(age(s.oldest_appeal_seconds, s.appeals_pending > 0), "Since filing") }
                    StatTile { label: "Decided", reading: reading(format_number(decided), "Upheld, reduced or lifted") }
                }
            }
            Chart { title: "Outcomes", period: "All time".to_string(), unit: "count".to_string(),
                time_zone: "UTC".to_string(), kind: ChartKind::Bar, show_data: true,
                timestamps: vec!["No action".into(), "Sanctioned".into(), "Upheld".into(), "Reduced".into(), "Lifted".into()],
                series: outcomes }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn board_renders_known_totals() {
        let summary: Summary = serde_json::from_value(json!({
            "open": 3, "claimed": 2, "resolved": 7, "high_priority": 1,
            "oldest_unresolved_seconds": 7200, "median_unresolved_seconds": 600,
            "median_resolution_seconds": 5400, "no_action": 4, "sanctioned": 3,
            "appeals_pending": 2, "oldest_appeal_seconds": 86400,
            "appeals_upheld": 1, "appeals_reduced": 2, "appeals_lifted": 1,
            "conversations": {"unassigned": 1, "assigned": 5, "ended": 9, "oldest_waiting_seconds": 0,
                "median_first_reply_seconds": 300, "p90_first_reply_seconds": 900,
                "median_resolution_seconds": 3600, "p90_resolution_seconds": 14400}
        }))
        .unwrap();
        let html = dioxus::ssr::render_element(board(&summary));
        for expected in [
            "Unresolved",
            ">5<",
            "3 open · 2 claimed",
            "High priority",
            ">1<",
            "Pending",
            ">2<",
            "Decided",
            ">4<",
            "Outcomes",
            "No action",
            "Sanctioned",
            "Lifted",
            "Support conversations",
            "1 without an owner",
        ] {
            assert!(html.contains(expected), "{expected} missing in {html}");
        }
        assert!(html.contains(&duration(7200)), "oldest age");
        assert!(html.contains(&duration(86400)), "oldest appeal");
    }

    #[test]
    fn directory_managers_without_case_access_find_the_page() {
        let network = Some(atoll_types::NetworkId::generate());
        let links = |name: &str| {
            let descriptor = serde_json::from_value(json!({
                "name": name, "version": 1, "summary": "", "description": "", "risk": "read",
                "capability": "test", "idempotent": true, "supports_plan": false,
                "input_schema": {}, "output_schema": {}
            }))
            .unwrap();
            let mut links = vec![];
            navigation(network, &[descriptor], &mut links);
            links
        };
        assert!(links("network.list").is_empty());
        for operation in [SUMMARY, staff::LIST, inbox::LIST] {
            let found = links(operation);
            assert_eq!(found[0].name, "Support");
            assert!(found[0].href.starts_with("/support"));
        }
    }

    #[test]
    fn empty_ages_show_a_dash() {
        let html = dioxus::ssr::render_element(board(&Summary::default()));
        assert!(html.contains("—"));
    }
}
