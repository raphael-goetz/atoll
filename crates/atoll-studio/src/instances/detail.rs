//! One instance: lifecycle timeline with reasons, health sparklines from the
//! node's ten-second samples, drain and stop through a reviewed plan, and
//! the console, log and file views.

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, Choice, EmptyKind, EmptyState, Glyph, KeyValue,
    ReadState, Reading, Scope, Skeleton, StatTile, Tabs, Timeline, TimelineEvent, format_number,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{
    ChangeDialog, Proposal, Replica, failure,
    files::FileBrowser,
    short, status_pill,
    streams::{ConsoleView, LogStream},
};
use crate::{Route, control, live, workspace::Session};

/// One process observation in a node health sample.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct ProcessSample {
    pub instance_id: InstanceId,
    pub generation: u64,
    pub cpu_millis: u32,
    pub rss_bytes: u64,
    #[serde(default)]
    pub runtime: Option<RuntimeSample>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct RuntimeSample {
    pub metrics: MetricSample,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct MetricSample {
    #[serde(default)]
    pub tps_milli: u32,
    #[serde(default)]
    pub players: u32,
    #[serde(default)]
    pub tick_count: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct HealthSample {
    pub at: Timestamp,
    pub heartbeat: Heartbeat,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Heartbeat {
    #[serde(default)]
    pub instances: Vec<ProcessSample>,
}

/// Oldest-first series for one generation. Missing samples leave gaps.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Series {
    pub cpu: Vec<Option<f64>>,
    pub memory: Vec<Option<f64>>,
    pub tps: Vec<Option<f64>>,
    pub players: Vec<Option<f64>>,
}

impl Series {
    pub(crate) fn new(samples: &[HealthSample], instance: InstanceId, generation: u64) -> Self {
        let mut series = Self::default();
        for sample in samples {
            let process = sample
                .heartbeat
                .instances
                .iter()
                .find(|p| p.instance_id == instance && p.generation == generation);
            series
                .cpu
                .push(process.map(|p| f64::from(p.cpu_millis) / 1000.0));
            series
                .memory
                .push(process.map(|p| p.rss_bytes as f64 / (1024.0 * 1024.0)));
            let metrics = process
                .and_then(|p| p.runtime.as_ref())
                .map(|r| &r.metrics)
                .filter(|m| m.tick_count >= 2);
            series
                .tps
                .push(metrics.map(|m| f64::from(m.tps_milli) / 1000.0));
            series.players.push(metrics.map(|m| f64::from(m.players)));
        }
        series
    }
}

fn metric(samples: &[Option<f64>], unit: &str, digits: usize, label: &str) -> Reading {
    match samples.iter().rev().flatten().next() {
        Some(last) => Reading::Available {
            value: format!("{last:.digits$}"),
            unit: unit.into(),
            comparison: label.into(),
            samples: samples.to_vec(),
        },
        None => Reading::Unavailable {
            last_updated: "no sample in the last 5 minutes".into(),
        },
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct View {
    pub group: String,
    pub environment: String,
    pub replica: Replica,
    pub series: Series,
}

async fn load(
    client: &Client,
    network: NetworkId,
    group: GroupId,
    instance: InstanceId,
    health: bool,
) -> Result<View, ApiError> {
    let input = json!({"network_id": network, "group_id": group});
    let info = super::read::<super::GroupInfo>(client, "group.get", &input).await?;
    let replica = control::list::<Replica>(client, "instance.list", input)
        .await?
        .into_iter()
        .find(|r| r.base.id == instance)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown instance"))?;
    let series = if health {
        let samples = super::read::<Vec<HealthSample>>(
            client,
            "node.health",
            &json!({"network_id": network, "node_id": replica.node_id}),
        )
        .await
        .unwrap_or_default();
        Series::new(&samples, instance, replica.generation)
    } else {
        Series::default()
    };
    Ok(View {
        group: info.name,
        environment: info.environment,
        replica,
        series,
    })
}

/// `/groups/:group/instances/:instance`.
#[component]
pub(crate) fn InstanceScreen(
    group: String,
    instance: String,
    view: Option<String>,
    path: Option<String>,
    file: Option<String>,
) -> Element {
    let session = use_context::<Session>();
    let Some(network) = session.network else {
        return rsx! { super::groups::GroupsScreen {} };
    };
    let (Ok(group_id), Ok(instance_id)) =
        (group.parse::<GroupId>(), instance.parse::<InstanceId>())
    else {
        return rsx! {
            EmptyState { title: "Unknown instance ID", kind: EmptyKind::Unavailable,
                guidance: "Check the link or open the group list.",
                action: rsx! { Button { label: "Open server groups", shell_link: true, href: Route::groups(Some(network)).to_string() } } }
        };
    };
    let allowed = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    if !allowed("group.get") || !allowed("instance.list") {
        return rsx! {
            EmptyState { title: "Network read access required", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for network read access to see this instance." }
        };
    }
    let client = session.client;
    let expired = session.expired;
    let health = allowed("node.health");
    let mut state = use_signal(|| ReadState::<View>::Loading);
    let mut updated = use_signal(String::new);
    let mut refresh = use_future(move || async move {
        loop {
            match load(&client(), network, group_id, instance_id, health).await {
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Ok(view) => {
                    updated.set(live::now());
                    state.set(ReadState::Ready(view));
                }
                Err(error) => {
                    let message = failure(&error);
                    let next = match state.peek().clone() {
                        ReadState::Ready(data) | ReadState::Stale { data, .. }
                            if error.code != ErrorCode::NotFound =>
                        {
                            ReadState::Stale {
                                data,
                                last_updated: updated.peek().clone(),
                            }
                        }
                        _ => ReadState::Failed { message },
                    };
                    state.set(next);
                }
            }
            live::wait(5_000).await;
        }
    });
    let mut change = use_signal(|| None::<Proposal>);
    let connected = session.connected();
    let tab = view.unwrap_or_else(|| "logs".into());
    let nav = use_navigator();
    let data = match &*state.read() {
        ReadState::Ready(data) | ReadState::Stale { data, .. } => Some(data.clone()),
        _ => None,
    };
    let scope = data.as_ref().map(|data| Scope {
        network: network.to_string(),
        environment: data.environment.clone(),
        target: format!("{} · {}", data.group, data.replica.short()),
    });
    let propose = {
        let scope = scope.clone();
        let data = data.clone();
        move |stop: bool| {
            let (Some(scope), Some(data)) = (scope.clone(), data.clone()) else {
                return;
            };
            change.set(Some(Proposal {
                title: format!(
                    "{} instance {}",
                    if stop { "Stop" } else { "Drain" },
                    data.replica.short()
                ),
                operation: if stop {
                    "instance.stop"
                } else {
                    "instance.drain"
                },
                input: json!({"network_id": network, "group_id": group_id,
                    "instance_id": instance_id, "generation": data.replica.generation}),
                scope,
                destructive: stop,
            }));
        }
    };
    let mut drain = propose.clone();
    let mut stop = propose;
    let tab_choice = |id: &str, label: &str, operation: &str| Choice {
        disabled: !allowed(operation),
        ..Choice::new(id, label)
    };
    let tabs = vec![
        tab_choice("logs", "Logs", "instance.logs"),
        tab_choice("console", "Console", "instance.logs"),
        tab_choice("files", "Files", "instance.files.list"),
    ];
    rsx! {
        InstancePanel { network, group_id, state: state(), can_drain: allowed("instance.drain"),
            can_stop: allowed("instance.stop"), on_drain: move |_| drain(false), on_stop: move |_| stop(true) }
        if let (Some(data), Some(scope)) = (data, scope) {
            Tabs { id: "instance-views", label: "Instance views", selected: tab.clone(), tabs,
                on_select: move |key: String| {
                    nav.replace(Route::instance(Some(network), group_id, instance_id, Some(&key), None, None));
                },
                match tab.as_str() {
                    "console" => rsx! {
                        ConsoleView { key: "{instance_id}-{data.replica.generation}", client, network, group_id,
                            replica: data.replica.clone(), group: data.group.clone(), scope: scope.clone(),
                            can_run: allowed("instance.console.send"), connected }
                    },
                    "files" => rsx! {
                        FileBrowser { key: "{instance_id}", client, network, group_id, instance_id,
                            path: path.clone().unwrap_or_default(), file: file.clone() }
                    },
                    _ => rsx! {
                        LogStream { key: "{instance_id}-{data.replica.generation}", client, network, group_id,
                            instance_id, generation: data.replica.generation, scope: scope.clone() }
                    },
                }
            }
        }
        if let Some(proposal) = change() {
            ChangeDialog { client, proposal, connected,
                on_close: move |_| change.set(None),
                on_applied: move |_| refresh.restart() }
        }
    }
}

fn timeline(replica: &Replica) -> Vec<TimelineEvent> {
    replica
        .transitions
        .iter()
        .enumerate()
        .rev()
        .map(|(index, step)| TimelineEvent {
            id: format!("transition-{index}"),
            title: format!("{:?}", step.phase),
            subtitle: Some(step.reason.replace('_', " ")),
            stamp: Some(
                step.at
                    .into_jiff()
                    .strftime("%Y-%m-%d %H:%M:%S UTC")
                    .to_string(),
            ),
            detail: format!(
                "Generation {} on node {}",
                step.generation,
                short(&step.node_id.to_string())
            ),
            icon: Some(match step.phase {
                control::Phase::Failed => Glyph::Warning,
                control::Phase::Stopped => Glyph::Close,
                control::Phase::Ready | control::Phase::Allocated => Glyph::Check,
                _ => Glyph::Clock,
            }),
            action: None,
        })
        .collect()
}

/// Presentational header, health and lifecycle of one instance.
#[component]
pub(crate) fn InstancePanel(
    network: NetworkId,
    group_id: GroupId,
    state: ReadState<View>,
    can_drain: bool,
    can_stop: bool,
    on_drain: EventHandler<()>,
    on_stop: EventHandler<()>,
) -> Element {
    let (data, stamp) = match &state {
        ReadState::Ready(data) => (data, None),
        ReadState::Stale { data, last_updated } => (data, Some(last_updated.clone())),
        ReadState::Loading => {
            return rsx! { Card { title: "Instance", div { aria_busy: "true", Skeleton {} Skeleton {} Skeleton {} } } };
        }
        ReadState::Empty | ReadState::Failed { .. } => {
            let message = match &state {
                ReadState::Failed { message } => message.clone(),
                _ => "This instance is not visible to you.".into(),
            };
            return rsx! {
                Card { title: "Instance",
                    Alert { tone: AlertTone::Danger, title: "Instance unavailable", body: message }
                    Button { label: "Open group", shell_link: true, href: Route::group(Some(network), group_id).to_string() }
                }
            };
        }
    };
    let replica = &data.replica;
    let base = &replica.base;
    let active = replica.active();
    let live_label = match &base.runtime_at {
        Some(at) => at.into_jiff().strftime("%H:%M:%S UTC").to_string(),
        None => "No current server report".into(),
    };
    rsx! {
        Card { title: "Instance {replica.short()}", last_updated: stamp,
            action: rsx! {
                div { class: "ui-row",
                    span { role: "status", {status_pill(replica)} }
                    if can_drain {
                        Button { label: "Drain", icon: Glyph::Pause, disabled: !active, on_press: move |_| on_drain.call(()) }
                    }
                    if can_stop {
                        Button { label: "Stop", icon: Glyph::Close, variant: ButtonVariant::Destructive, disabled: !active,
                            on_press: move |_| on_stop.call(()) }
                    }
                }
            },
            div { class: "ui-stack",
                if let Some(request) = base.request() {
                    p { role: "status", "{request}" }
                }
                KeyValue { items: vec![
                    ("Group".into(), data.group.clone()),
                    ("Environment".into(), data.environment.clone()),
                    ("Instance".into(), base.id.to_string()),
                    ("Generation".into(), format_number(replica.generation)),
                    ("Template revision".into(), format_number(replica.revision)),
                    ("Node".into(), short(&replica.node_id.to_string())),
                    ("Port".into(), replica.port.to_string()),
                    ("Automatic restarts".into(), format_number(replica.restarts)),
                    ("Last server report".into(), live_label),
                ] }
                div { class: "studio-metrics", role: "group", aria_label: "Health over the last 5 minutes",
                    StatTile { label: "CPU", reading: metric(&data.series.cpu, "cores", 2, "Ten-second node samples") }
                    StatTile { label: "Memory", reading: metric(&data.series.memory, "MiB", 0, "Resident memory") }
                    StatTile { label: "Tick rate", reading: metric(&data.series.tps, "TPS", 1, "Ticks per second") }
                    StatTile { label: "Players", reading: match base.runtime.as_ref().and_then(|r| r.connections) {
                        Some(n) => Reading::Available { value: format_number(n), unit: String::new(),
                            comparison: "Current server report".into(), samples: data.series.players.clone() },
                        None => metric(&data.series.players, "", 0, "Reported by the server"),
                    } }
                }
            }
        }
        Card { title: "Lifecycle",
            div { class: "studio-events", role: "region", aria_label: "Lifecycle transitions", tabindex: "0",
                Timeline { label: "Transitions with reasons, newest first", stacked: true,
                    events: if replica.transitions.is_empty() { ReadState::Empty } else { ReadState::Ready(timeline(replica)) } }
            }
        }
    }
}
