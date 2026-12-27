//! Installation readings, server group capacity and committed changes.

mod about;
#[allow(unused_imports, reason = "The Settings page mounts this component")]
pub(crate) use about::AboutInstallation;
use about::{InstallationMetrics, listing};
pub(crate) use about::{duration, reading};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, Connection, EmptyKind, EmptyState, Glyph, Icon,
    ReadState, Skeleton, Status, StatusPill, Tag, TagTone, Timeline, TimelineEvent, format_number,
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
    let operations = listing(&catalog.read());
    rsx! {
        if network.is_none() && catalog.read().iter().any(|op| op.name == "backup.status") {
            BackupNotice {}
        }
        OverviewPanel {
            data: state.visible().clone(), connection: state.connection(&topics), topics, operations,
            paused: state.paused.is_some(), pending: state.pending(), on_pause: move |_| live.write().toggle(),
            on_retry: retry, groups: rsx! { crate::control::ServerGroups {} },
        }
        if can_check_sessions {
            crate::player::PlayerLookup { client, paused: state.paused.is_some(), on_expired: expired }
        }
        div { class: "ui-row",
            Button { label: "Open operations console", variant: ButtonVariant::Primary, icon: Glyph::Terminal,
                shell_link: true, href: Route::operations(network, String::new()).to_string() }
        }
    }
}

#[component]
fn BackupNotice() -> Element {
    let Session {
        client, catalog, ..
    } = use_context::<Session>();
    let mut status = use_resource(move || async move {
        client()
            .read::<serde_json::Value>("backup.status", &serde_json::json!({}))
            .await
    });
    let view = status.read();
    let manage = catalog
        .read()
        .iter()
        .any(|op| op.name == "backup.configure");
    rsx! {
        match &*view {
            Some(Ok(response)) if response.output["suspended"] == true => rsx! {
                Alert {
                    tone: AlertTone::Warning,
                    title: "Backups suspended after restore",
                    body: "This installation will not write backups, prune generations or expire erased data until an owner reviews and applies the backup settings.",
                    actions: rsx! {
                        if manage {
                            Button { label: "Review backup settings", shell_link: true,
                                href: Route::operations(None, "backup.configure".into()).to_string() }
                        }
                    }
                }
            },
            Some(Err(_)) => rsx! {
                Alert { title: "Backup status unavailable", tone: AlertTone::Warning,
                    body: "Check the connection and try again.",
                    actions: rsx! { Button { label: "Retry", on_press: move |_| status.restart() } }
                }
            },
            _ => rsx! {},
        }
    }
}

fn activity(data: &Snapshot) -> Element {
    let events = data
        .events
        .iter()
        .rev()
        .map(|(cursor, name)| TimelineEvent {
            id: cursor.to_string(),
            title: name.clone(),
            subtitle: None,
            stamp: None,
            detail: format!("Cursor {cursor}"),
            icon: Some(match name.split_once('.').map(|(domain, _)| domain) {
                Some("group" | "instance") => Glyph::Servers,
                Some("role" | "account") => Glyph::Shield,
                _ => Glyph::Activity,
            }),
            action: None,
        })
        .collect();
    rsx! {
        div { class: "studio-events", role: "region", aria_label: "Recent events", tabindex: "0",
            Timeline { label: "Last 50 authorized events, newest first", stacked: true,
                events: ReadState::Ready(events) }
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
    groups: Option<Element>,
    operations: Option<String>,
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
            if paused { span { class: "ui-caption", "{format_number(pending)} new events" } }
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
                    div { class: "studio-metrics",
                        for i in 0..3 {
                            div { key: "{i}", class: "ui-stat", Skeleton {} Skeleton {} Skeleton {} }
                        }
                    }
                },
                ReadState::Empty => rsx! {
                    EmptyState { title: "Installation details restricted", kind: EmptyKind::MissingAccess,
                        compact: true, guidance: "Ask an administrator for access to installation details." }
                },
                ReadState::Failed {message} => rsx! {
                    Alert { tone: AlertTone::Danger, title: "Installation details unavailable", body: message.clone() }
                },
                ReadState::Ready(info) | ReadState::Stale {data: info, ..} => rsx! {
                    InstallationMetrics { info: info.clone(), operations: operations.clone() }
                },
            }
        }
        {groups}
        Card { title: "Committed changes", tag: rsx! { Tag { label: "Activity", tone: TagTone::Pink } },
            div { class: "ui-stack",
                if topics.is_empty() {
                    p { "Your current role has no changes to follow here." }
                } else {
                    details { class: "ui-disclosure",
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
                        {activity(&data)}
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
            "Committed changes",
        ] {
            assert!(html.contains(cue), "{cue}");
        }
        let paused = render(ReadState::Ready(info), true);
        assert!(paused.contains("Resume updates") && paused.contains("2 new events"));
    }

    #[test]
    fn waiting_missing_access_and_failures_are_distinct() {
        assert!(render(ReadState::Loading, false).contains("aria-busy=\"true\""));
        assert!(render(ReadState::Empty, false).contains("access to installation details"));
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

    #[component]
    fn ActivityFixture() -> Element {
        rsx! {
            OverviewPanel {
                data: Snapshot {
                    system: ReadState::Ready(Info {
                        version: "1.2.3".into(), build: "test".into(),
                        uptime_seconds: 65, operation_count: 12345,
                    }),
                    updated: None,
                    events: [(1010, "group.create".into()), (1020, "group.scale".into())].into(),
                },
                connection: Connection::Connected, paused: false, pending: 0,
                topics: vec!["group.create".into(), "group.scale".into()],
                on_pause: |_| {}, on_retry: |_| {},
            }
        }
    }

    #[test]
    fn metrics_group_counts_and_activity_preserves_raw_cursors_newest_first() {
        let html = dioxus::ssr::render_element(rsx! { ActivityFixture {} });
        assert_eq!(html.matches("class=\"ui-stat\"").count(), 3);
        assert!(html.contains("12,345") && html.contains("1.2.3"));
        let feed = html.split_once("aria-label=\"Recent events\"").unwrap().1;
        assert!(feed.contains("class=\"ui-timeline\""));
        assert!(feed.find("Cursor 1020").unwrap() < feed.find("Cursor 1010").unwrap());
        assert!(feed.find("group.scale").unwrap() < feed.find("group.create").unwrap());
    }
}
