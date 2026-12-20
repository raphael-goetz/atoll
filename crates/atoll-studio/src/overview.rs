//! Installation readings and committed events. A missing telemetry contract is
//! not evidence of an empty network.

use atoll_ui::{
    Button, Card, Connection, Glyph, Icon, ReadState, Reading, Skeleton, StatTile, Status,
    StatusPill,
};
use dioxus::prelude::*;

use crate::{
    Route,
    live::{self, Info, Snapshot},
    workspace::Session,
};

#[component]
pub(super) fn OverviewScreen() -> Element {
    let Session {
        catalog,
        network,
        mut live,
        retry,
        client,
        expired,
        ..
    } = use_context::<Session>();
    let topics = live::topics(&catalog.read());
    let can_check_sessions = network.is_some()
        && ["player.lookup", "player.sessions"].iter().all(|name| {
            catalog
                .read()
                .iter()
                .any(|op| op.name == *name && !op.supports_plan)
        });
    let state = live.read();
    rsx! {
        OverviewPanel {
            data: state.visible().clone(), connection: state.connection(&topics), topics,
            paused: state.paused.is_some(), pending: state.pending(), on_pause: move |_| live.write().toggle(),
            on_retry: retry,
        }
        if can_check_sessions {
            crate::player::PlayerLookup { client, paused: state.paused.is_some(), on_expired: expired }
        }
        div { class: "ui-row",
            Link { to: Route::operations(network, String::new()), "Open operations console" }
        }
    }
}

fn duration(seconds: u64) -> String {
    if seconds >= 86_400 {
        format!("{}d {}h", seconds / 86_400, seconds / 3600 % 24)
    } else if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, seconds / 60 % 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn reading(value: String, comparison: &str) -> Reading {
    Reading::Available {
        value,
        unit: String::new(),
        comparison: comparison.into(),
        samples: vec![],
    }
}

#[component]
fn InstallationMetrics(info: Info) -> Element {
    rsx! {
        div { class: "ui-grid studio-metrics",
            StatTile { label: "Control uptime", reading: reading(duration(info.uptime_seconds), "Since the current process started") }
            StatTile { label: "Authorized operations", reading: reading(info.operation_count.to_string(), "Visible in this scope") }
            StatTile { label: "Atoll version", reading: reading(info.version, &info.build) }
        }
    }
}

#[component]
fn OverviewPanel(
    data: Snapshot,
    connection: Connection,
    topics: Vec<String>,
    paused: bool,
    pending: usize,
    on_pause: EventHandler<()>,
    on_retry: EventHandler<()>,
) -> Element {
    let stale = !connection.is_connected() || paused;
    let loading = matches!(data.system, ReadState::Loading);
    let status = match (&connection, paused) {
        (_, true) => "Paused",
        (Connection::Connected, _) => "Live",
        (Connection::Reconnecting { .. }, _) if loading => "Connecting",
        _ => "Stale",
    };
    let tone = if loading {
        Status::Syncing
    } else if stale {
        Status::Stale
    } else {
        Status::Healthy
    };
    rsx! {
        div { class: "ui-row studio-freshness",
            span { role: "status", StatusPill { status: tone, label: status } }
            if let Some(time) = &data.updated {
                span { class: "ui-caption", "Last updated " time { "{time}" } }
            }
            if paused { span { class: "ui-caption", "{pending} new events" } }
            div { class: "ui-row",
                if !connection.is_connected() && !loading {
                    Button { label: "Retry", icon: Glyph::Retry, on_press: on_retry }
                }
                Button { label: if paused { "Resume updates" } else { "Pause updates" },
                    icon: if paused { Glyph::Play } else { Glyph::Pause }, disabled: loading, on_press: on_pause }
            }
        }
        section { aria_label: "Installation", aria_busy: "{loading}",
            match &data.system {
                ReadState::Loading => rsx! {
                    div { class: "ui-grid studio-metrics",
                        for i in 0..3 {
                            div { key: "{i}", class: "ui-stat", Skeleton {} Skeleton {} Skeleton {} }
                        }
                    }
                },
                ReadState::Empty => rsx! { p { "Installation details require system.read in this scope." } },
                ReadState::Failed {message} => rsx! { p { role: "alert", "{message}" } },
                ReadState::Ready(info) | ReadState::Stale {data: info, ..} => rsx! {
                    InstallationMetrics { info: info.clone() }
                },
            }
        }
        div { class: "ui-grid studio-overview",
            Card { title: "Committed changes",
                div { class: "ui-stack",
                    if topics.is_empty() {
                        p { "No authorized event streams in this scope." }
                    } else {
                        details {
                            summary { "Following {topics.len()} operations" }
                            ul { class: "studio-topics",
                                for name in topics { li { key: "{name}", code { "{name}" } } }
                            }
                        }
                        if data.events.is_empty() {
                            p { class: "studio-waiting",
                                Icon { glyph: Glyph::Activity, size: 24 }
                                if paused { "Updates paused" }
                                else if connection.is_connected() { "Waiting for committed changes" }
                                else { "Waiting for the event stream" }
                            }
                        } else {
                            div { class: "ui-data-scroll", role: "region", aria_label: "Recent events", tabindex: "0",
                                table {
                                    caption { class: "ui-sr-only", "Last 50 authorized events, newest first" }
                                    thead { tr { th { scope: "col", "Operation" } th { scope: "col", "Cursor" } } }
                                    tbody {
                                        for (cursor, name) in data.events.iter().rev() {
                                            tr { key: "{cursor}", th { scope: "row", code { "{name}" } }
                                                td { "{cursor}" } }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Card { title: "Network telemetry",
                div { class: "ui-stack",
                    for (label, glyph) in [("Players online", Glyph::Players), ("Running servers", Glyph::Servers), ("Tick rate", Glyph::Activity)] {
                        div { key: "{label}", class: "ui-row studio-missing",
                            Icon { glyph } "{label}" span { class: "ui-caption", "Unavailable" }
                        }
                    }
                    p { class: "ui-caption",
                        "This API has no network totals, server group list or tick samples. Check the operations console for available queries."
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn OverviewFixture(system: ReadState<Info>, paused: bool) -> Element {
        let data = Snapshot {
            system,
            updated: Some("12:30 UTC".to_string()),
            ..Snapshot::default()
        };
        rsx! {
            OverviewPanel { data, connection: Connection::Offline {last_updated: "12:30 UTC".into()},
                topics: vec!["role.create".into()], paused, pending: 2, on_pause: |_| {}, on_retry: |_| {} }
        }
    }

    fn render(system: ReadState<Info>, paused: bool) -> String {
        dioxus::ssr::render_element(rsx! { OverviewFixture { system, paused } })
    }

    #[test]
    fn disconnected_and_paused_views_keep_the_last_sample_and_offer_recovery() {
        let info = Info {
            version: "test".into(),
            build: "debug".into(),
            uptime_seconds: 65,
            operation_count: 7,
        };
        let html = render(
            ReadState::Stale {
                data: info.clone(),
                last_updated: "12:30 UTC".into(),
            },
            false,
        );
        for cue in [
            "Stale",
            "Retry",
            "Last updated",
            "12:30 UTC",
            "1m 5s",
            "Unavailable",
        ] {
            assert!(html.contains(cue), "{cue}");
        }
        let paused = render(ReadState::Ready(info), true);
        assert!(paused.contains("Resume updates") && paused.contains("2 new events"));
    }

    #[test]
    fn waiting_missing_access_and_failures_are_distinct() {
        assert!(render(ReadState::Loading, false).contains("aria-busy=\"true\""));
        assert!(render(ReadState::Empty, false).contains("system.read"));
        assert!(
            render(
                ReadState::Failed {
                    message: "Refresh failed".into()
                },
                false
            )
            .contains("Refresh failed")
        );
    }
}
