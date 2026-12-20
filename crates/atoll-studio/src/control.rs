//! Control-plane summaries. Read only the fields needed for the overview,
//! leaving placement details and transition histories out of the view model.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, CallRequest, ErrorCode, GroupId, InstanceId, NetworkId, Timestamp};
use atoll_ui::{
    Button, Card, EmptyKind, EmptyState, Glyph, ReadState, Skeleton, Status, StatusPill,
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Route, live, workspace::Session};

// Keep installation-wide refreshes bounded even on a large installation.
const NETWORKS_PER_PAGE: usize = 4;
const ROWS_PER_PAGE: usize = 25;

/// Read a complete registry list. Partial pages never become live totals.
pub(super) async fn list<T: DeserializeOwned>(
    client: &Client,
    operation: &str,
    input: Value,
) -> Result<Vec<T>, ApiError> {
    let mut call = CallRequest {
        input,
        ..CallRequest::default()
    };
    let mut rows = Vec::new();
    loop {
        let response = client.invoke::<Vec<T>>(operation, &call).await?;
        rows.extend(response.output);
        let Some(next) = response.next_cursor else {
            return Ok(rows);
        };
        if call.cursor.as_ref() == Some(&next) {
            return Err(ApiError::new(ErrorCode::Conflict, "Repeated list cursor"));
        }
        call.cursor = Some(next);
    }
}

#[derive(Deserialize)]
struct Group {
    id: GroupId,
    name: String,
    environment: String,
    policy: Policy,
    manual: Option<Override>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Policy {
    Fixed { replicas: u32 },
    ReadyBuffer { ready: u32, max: u32 },
}

#[derive(Deserialize)]
struct Override {
    replicas: u32,
    expires_at: Timestamp,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Instance {
    id: InstanceId,
    group_id: GroupId,
    intent: Intent,
    phase: Phase,
    runtime: Option<Runtime>,
    runtime_at: Option<Timestamp>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Runtime {
    phase: RuntimePhase,
    connections: Option<u32>,
    metrics: Metrics,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum RuntimePhase {
    Preparing,
    Ready,
    Serving,
    Draining,
    Saving,
    Stopped,
    Failed,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Metrics {
    tps_milli: u32,
    tick_count: u64,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Run,
    Drain,
    Stop,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Pending,
    Assigned,
    Preparing,
    Starting,
    Ready,
    Allocated,
    Draining,
    Saving,
    Stopped,
    Failed,
}

impl Phase {
    fn status(self) -> Status {
        match self {
            Self::Ready | Self::Allocated => Status::Healthy,
            Self::Pending | Self::Assigned | Self::Preparing | Self::Starting => Status::Starting,
            Self::Draining | Self::Saving => Status::Syncing,
            Self::Stopped => Status::Offline,
            Self::Failed => Status::Failed,
        }
    }
}

#[derive(Clone, Default, PartialEq)]
struct Counts {
    running: u32,
    allocated: u32,
    phases: BTreeMap<Phase, u32>,
    instances: Vec<Instance>,
}

#[derive(Clone, PartialEq)]
struct Row {
    id: GroupId,
    name: String,
    location: String,
    desired: u32,
    counts: Counts,
}

fn summarize(
    network_name: &str,
    groups: Vec<Group>,
    instances: Vec<Instance>,
    now: Timestamp,
) -> Result<Vec<Row>, ApiError> {
    let mut counts = BTreeMap::<GroupId, Counts>::new();
    for instance in instances {
        let group = counts.entry(instance.group_id).or_default();
        *group.phases.entry(instance.phase).or_default() += 1;
        if instance.intent == Intent::Run {
            group.running += u32::from(matches!(instance.phase, Phase::Ready | Phase::Allocated));
            group.allocated += u32::from(instance.phase == Phase::Allocated);
        }
        group.instances.push(instance);
    }
    let mut rows = Vec::with_capacity(groups.len());
    for group in groups {
        let counts = counts.remove(&group.id).unwrap_or_default();
        // group.list returns the policy. Display the target using the rules
        // in crates/atoll-control/src/planner.rs at sample time.
        let desired = match group.manual.filter(|m| m.expires_at > now) {
            Some(target) => target.replicas,
            None => match group.policy {
                Policy::Fixed { replicas } => replicas,
                Policy::ReadyBuffer { ready, max } => {
                    ready.saturating_add(counts.allocated).min(max)
                }
            },
        };
        let location = if network_name.is_empty() {
            group.environment
        } else {
            format!("{network_name} · {}", group.environment)
        };
        rows.push(Row {
            id: group.id,
            name: group.name,
            location,
            desired,
            counts,
        });
    }
    if !counts.is_empty() {
        // A group was added between the two reads. Retain the last full
        // sample until we can account for every returned instance again.
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Server groups changed during refresh",
        ));
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

type Targets = Vec<(NetworkId, String)>;

async fn load(client: &Client, targets: &[(NetworkId, String)]) -> Result<Vec<Row>, ApiError> {
    let mut rows = Vec::new();
    for (id, name) in targets {
        let input = json!({"network_id": id});
        let groups = list::<Group>(client, "group.list", input.clone()).await?;
        if !groups.is_empty() {
            let instances = list::<Instance>(client, "instance.list", input).await?;
            rows.extend(summarize(name, groups, instances, Timestamp::now())?);
        }
    }
    Ok(rows)
}

/// Retained by the scoped workspace so a paused view survives navigation.
#[derive(Default)]
pub(super) struct Groups {
    targets: Targets,
    rows: ReadState<Vec<Row>>,
    updated: String,
    page: usize,
}

impl Groups {
    fn update(&mut self, targets: &[(NetworkId, String)], result: Result<Vec<Row>, ApiError>) {
        if self.targets != targets {
            self.targets = targets.to_vec();
            self.rows = ReadState::Loading;
            self.updated.clear();
        }
        self.rows = match result {
            Ok(rows) => {
                self.updated = live::now();
                if rows.is_empty() {
                    ReadState::Empty
                } else {
                    ReadState::Ready(rows)
                }
            }
            Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound) => {
                ReadState::Failed {
                    message: "Check that the network still exists and you have access to it."
                        .into(),
                }
            }
            Err(_) => match std::mem::take(&mut self.rows) {
                ReadState::Ready(data) | ReadState::Stale { data, .. } => ReadState::Stale {
                    data,
                    last_updated: self.updated.clone(),
                },
                _ => ReadState::Failed {
                    message: "Couldn’t refresh server groups. Try again.".into(),
                },
            },
        };
    }
}

#[component]
fn Poll(targets: Targets) -> Element {
    let Session {
        client,
        mut groups,
        expired,
        ..
    } = use_context::<Session>();
    use_future(move || {
        let targets = targets.clone();
        async move {
            loop {
                let result = load(&client(), &targets).await;
                if matches!(&result, Err(error) if error.code == ErrorCode::Unauthorized) {
                    expired.call(());
                    return;
                }
                let quick = targets.len() == 1 && result.is_ok();
                groups.write().update(&targets, result);
                if quick {
                    // Two reads per refresh for a small network. Back off
                    // on errors and when polling several networks together.
                    live::wait(2_000).await;
                } else {
                    live::interval().await;
                }
            }
        }
    });
    rsx! {}
}

#[component]
pub(super) fn ServerGroups() -> Element {
    let Session {
        catalog,
        network,
        networks,
        groups,
        live,
        switch_network,
        mut reload_networks,
        ..
    } = use_context::<Session>();
    let mut attempt = use_signal(|| 0u64);
    let allowed = |name: &str| catalog.read().iter().any(|op| op.name == name);
    if !allowed("group.list") || !allowed("instance.list") {
        return rsx! {
            Card { title: "Server groups",
                p { "Ask an administrator for network read access to see groups and instances." }
            }
        };
    }
    let paused = live.read().paused.is_some();
    let suspended = paused || live.read().throttled;
    let current = groups.read();
    let mut network_count = 1;
    let mut page = 0;
    let mut directory_stale = false;
    let targets: Targets = if let Some(id) = network {
        vec![(id, String::new())]
    } else {
        let directory = networks.read();
        directory_stale = matches!(*directory, ReadState::Stale { .. });
        match &*directory {
            ReadState::Ready(nets) | ReadState::Stale { data: nets, .. } => {
                network_count = nets.len();
                page = current
                    .page
                    .min(nets.len().saturating_sub(1) / NETWORKS_PER_PAGE);
                // New networks must not dislodge a paused page, but a scope
                // no longer in the directory must disappear immediately.
                if paused
                    && !current.targets.is_empty()
                    && current
                        .targets
                        .iter()
                        .all(|(id, _)| nets.iter().any(|net| net.id == *id))
                {
                    current.targets.clone()
                } else {
                    nets.iter()
                        .skip(page * NETWORKS_PER_PAGE)
                        .take(NETWORKS_PER_PAGE)
                        .map(|n| (n.id, n.name.clone()))
                        .collect()
                }
            }
            ReadState::Loading => return rsx! { Card { title: "Server groups", Loading {} } },
            ReadState::Failed { message } => {
                return rsx! {
                    Card { title: "Server groups",
                        p { role: "alert", "{message}" }
                        Button { label: "Retry network list", on_press: move |_| reload_networks.restart(), icon: Glyph::Retry }
                    }
                };
            }
            ReadState::Empty => Vec::new(),
        }
    };
    if targets.is_empty() {
        return rsx! {
            Card { title: "Server groups",
                EmptyState { title: "No networks yet", kind: EmptyKind::FirstUse, compact: true,
                    guidance: "Set up a network before adding server groups.",
                    action: rsx! {
                        if allowed("network.create") {
                            Link { to: Route::operations(None, "network.create".into()), "Create network" }
                        }
                    }
                }
            }
        };
    }
    let rows = if current.targets == targets {
        &current.rows
    } else {
        &ReadState::Loading
    };
    let stale = matches!(rows, ReadState::Stale { .. });
    let disconnected = !live
        .read()
        .connection(&live::topics(&catalog.read()))
        .is_connected();
    let stamp = ((stale || suspended || directory_stale || disconnected)
        && !matches!(rows, ReadState::Loading | ReadState::Failed { .. }))
    .then(|| current.updated.clone());
    let key = format!("{targets:?}");
    let create_in = match targets.as_slice() {
        [(id, _)] if network_count == 1 => Some(*id),
        _ => None,
    };
    let can_create = allowed("group.create");
    let guidance = match (can_create, create_in) {
        (false, _) => "Groups and instance counts appear here once an operator adds a group.",
        (true, None) => "Choose a network to add its first server group.",
        (true, Some(_)) => "Add a server group to track its running instances here.",
    };
    let mut groups = groups;
    rsx! {
        if !suspended {
            for selection in [targets] {
                Poll { key: "{key}/{attempt}", targets: selection }
            }
        }
        Card { title: "Server groups", last_updated: stamp,
            action: rsx! {
                if stale || matches!(rows, ReadState::Failed { .. }) {
                    Button { label: "Retry", icon: Glyph::Retry, disabled: suspended, on_press: move |_| attempt += 1 }
                }
                if network.is_none() && network_count > 1 {
                    Button { label: "Choose network", on_press: switch_network }
                }
            },
            if network_count > NETWORKS_PER_PAGE {
                Pager { label: "Networks", page, count: network_count, size: NETWORKS_PER_PAGE,
                    disabled: suspended, on_page: move |index| groups.write().page = index }
            }
            match rows {
                ReadState::Loading if suspended => rsx! { p { "Waiting for live updates to resume." } },
                ReadState::Loading => rsx! { Loading {} },
                ReadState::Failed { message } => rsx! { p { role: "alert", "{message}" } },
                ReadState::Empty => rsx! {
                    EmptyState {
                        title: if network_count > NETWORKS_PER_PAGE { "No server groups on this page" } else { "No server groups yet" },
                        kind: EmptyKind::FirstUse, compact: true,
                        guidance,
                        action: rsx! {
                            if can_create && create_in.is_some() {
                                Link { to: Route::operations(create_in, "group.create".into()), "Create group" }
                            }
                        }
                    }
                },
                ReadState::Ready(data) | ReadState::Stale { data, .. } => rsx! {
                    GroupTable { key: "{key}", rows: data.clone() }
                },
            }
        }
    }
}

#[component]
fn Loading() -> Element {
    rsx! {
        div { class: "ui-stack", aria_busy: "true",
            for row in 0..5 { div { key: "{row}", Skeleton {} } }
        }
    }
}

#[component]
fn Pager(
    label: String,
    page: usize,
    count: usize,
    size: usize,
    disabled: bool,
    on_page: EventHandler<usize>,
) -> Element {
    let start = page * size;
    let end = (start + size).min(count);
    rsx! {
        div { class: "ui-row studio-groups-pager",
            span { class: "ui-caption", role: "status", "{label} {start + 1}–{end} of {count}" }
            Button { label: "Previous", disabled: disabled || page == 0, on_press: move |_| on_page.call(page.saturating_sub(1)) }
            Button { label: "Next", disabled: disabled || end == count, on_press: move |_| on_page.call(page + 1) }
        }
    }
}

// A missing report from any active instance makes the total unknown.
// Terminal assignments hold no connections and never report again.
fn players<'a>(instances: impl Iterator<Item = &'a Instance>) -> String {
    let mut total = None;
    for instance in instances.filter(|i| !matches!(i.phase, Phase::Stopped | Phase::Failed)) {
        let Some(count) = instance.runtime.as_ref().and_then(|r| r.connections) else {
            return "—".into();
        };
        *total.get_or_insert(0_u64) += u64::from(count);
    }
    total.map_or_else(|| "—".into(), |count| count.to_string())
}

fn observation(runtime: &Runtime, at: Option<Timestamp>) -> Element {
    let occupancy = match runtime.connections {
        Some(1) => "1 player".into(),
        Some(n) => format!("{n} players"),
        None => "Player count unknown".into(),
    };
    let tps = f64::from(runtime.metrics.tps_milli) / 1000.0;
    let sample = at.map(|stamp| {
        (
            stamp,
            stamp.into_jiff().strftime("%H:%M:%S UTC").to_string(),
        )
    });
    rsx! {
        div { class: "ui-row",
            strong { "{runtime.phase:?}" }
            span { "{occupancy}" }
            if runtime.metrics.tick_count >= 2 {
                span { title: "Ticks per second", "{tps:.1} TPS" }
            }
            if let Some((at, time)) = sample {
                time { class: "ui-caption", datetime: "{at}", title: "{at}", "{time}" }
            }
        }
    }
}

fn instance_state(instance: &Instance, single: bool) -> Element {
    let phase = instance.phase;
    let label = if single {
        format!("1 {phase:?}")
    } else {
        format!("{phase:?}")
    };
    rsx! {
        div { class: "studio-instance",
            div { class: "ui-row",
                StatusPill { status: phase.status(), label }
                code { "{instance.id}" }
            }
            if let Some(runtime) = &instance.runtime {
                {observation(runtime, instance.runtime_at)}
            } else if !matches!(phase, Phase::Stopped | Phase::Failed) {
                span { class: "ui-caption", "No current server report" }
            }
        }
    }
}

fn phases(counts: &Counts) -> Element {
    match counts.instances.as_slice() {
        [] => rsx! { span { class: "ui-caption", "No instances" } },
        [instance] => instance_state(instance, true),
        instances => rsx! {
            div { class: "ui-row",
                for (phase, count) in &counts.phases {
                    StatusPill { key: "{phase:?}", status: phase.status(), label: "{count} {phase:?}" }
                }
            }
            details {
                summary { "View {instances.len()} instances" }
                for instance in instances {
                    div { key: "{instance.id}", {instance_state(instance, false)} }
                }
            }
        },
    }
}

#[component]
fn GroupTable(rows: Vec<Row>) -> Element {
    let mut page = use_signal(|| 0usize);
    let index = page().min(rows.len().saturating_sub(1) / ROWS_PER_PAGE);
    let running: u64 = rows.iter().map(|r| u64::from(r.counts.running)).sum();
    let desired: u64 = rows.iter().map(|r| u64::from(r.desired)).sum();
    let online = players(rows.iter().flat_map(|r| &r.counts.instances));
    rsx! {
        div { class: "ui-stack studio-groups",
            div { class: "ui-row",
                strong { "Players online · {online}" }
                strong { "Running servers · {running} / {desired} desired" }
                span { class: "ui-caption", "A dash means no complete player count. TPS measures ticks per second." }
            }
            div { class: "ui-data-scroll", role: "region", aria_label: "Server groups and instances", tabindex: "0",
                table {
                    caption { class: "ui-sr-only", "Running and desired servers by group, with instance lifecycle counts" }
                    thead { tr {
                        th { scope: "col", "Group" }
                        th { scope: "col", "data-numeric": "true", "Running / desired" }
                        th { scope: "col", "data-numeric": "true", "Players" }
                        th { scope: "col", class: "studio-group-phases", "Instance states" }
                    } }
                    tbody {
                        for row in rows.iter().skip(index * ROWS_PER_PAGE).take(ROWS_PER_PAGE) {
                            tr { key: "{row.id}",
                                th { scope: "row",
                                    "{row.name}"
                                    span { class: "ui-caption", "{row.location}" }
                                    details {
                                        summary { "Instance states" }
                                        {phases(&row.counts)}
                                    }
                                }
                                td { "data-numeric": "true", "{row.counts.running} / {row.desired}" }
                                td { "data-numeric": "true", {players(row.counts.instances.iter())} }
                                td { class: "studio-group-phases", {phases(&row.counts)} }
                            }
                        }
                    }
                }
            }
            if rows.len() > ROWS_PER_PAGE {
                Pager { label: "Groups", page: index, count: rows.len(), size: ROWS_PER_PAGE,
                    disabled: false, on_page: move |value| page.set(value) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(policy: Value, manual: Value, now: Timestamp) -> Vec<Row> {
        let id = GroupId::generate();
        let group = serde_json::from_value(json!({
            "id":id, "name":"Harbour", "environment":"preview",
            "policy":policy, "manual":manual, "revision":1
        }))
        .unwrap();
        let instances = [
            ("ready", "run"),
            ("allocated", "run"),
            ("allocated", "drain"),
            ("starting", "run"),
            ("failed", "run"),
            ("stopped", "stop"),
        ]
        .into_iter()
        .map(|(phase, intent)| {
            serde_json::from_value(json!({
                "id":InstanceId::generate(), "group_id":id, "intent":intent, "phase":phase, "transitions":[]
            }))
            .unwrap()
        })
        .collect();
        summarize("Island", vec![group], instances, now).unwrap()
    }

    #[test]
    fn targets_match_fixed_buffer_and_unexpired_override_rules() {
        let now: Timestamp = "2026-01-03T00:00:00Z".parse().unwrap();
        let buffer = json!({"ready_buffer":{"ready":3,"max":6}});
        let fixed = json!({"fixed":{"replicas":7}});
        let active = json!({"replicas":5,"expires_at":"2026-01-04T00:00:00Z"});
        let expired = json!({"replicas":5,"expires_at":now});
        assert_eq!(sample(fixed, Value::Null, now)[0].desired, 7);
        assert_eq!(sample(buffer.clone(), active, now)[0].desired, 5);
        let summary = sample(buffer, expired, now);
        let row = &summary[0];
        assert_eq!(row.desired, 4);
        assert_eq!(row.counts.running, 2);
        assert_eq!(row.counts.phases[&Phase::Allocated], 2);
        let capped = json!({"ready_buffer":{"ready":3,"max":3}});
        assert_eq!(sample(capped, Value::Null, now)[0].desired, 3);
    }

    #[test]
    fn complete_samples_survive_failures_but_never_scope_changes_or_denials() {
        let mut state = Groups::default();
        let targets = vec![(NetworkId::generate(), "Island".into())];
        let rows = sample(
            json!({"fixed":{"replicas":3}}),
            Value::Null,
            Timestamp::now(),
        );
        state.update(&targets, Ok(rows.clone()));
        state.updated = "04:20 UTC".into();
        let offline = || Err(ApiError::new(ErrorCode::Unavailable, "Offline"));
        state.update(&targets, offline());
        assert!(
            matches!(&state.rows, ReadState::Stale { data, last_updated } if *data == rows && last_updated == "04:20 UTC")
        );
        state.update(&targets, Err(ApiError::new(ErrorCode::Forbidden, "Denied")));
        assert!(matches!(state.rows, ReadState::Failed { .. }));
        state.update(&targets, Ok(rows));
        state.update(&[(NetworkId::generate(), "Lagoon".into())], offline());
        assert!(matches!(state.rows, ReadState::Failed { .. }));
        assert!(state.updated.is_empty());
    }

    #[test]
    fn conflicting_group_and_instance_lists_do_not_publish_incomplete_totals() {
        let instance = Instance {
            id: InstanceId::generate(),
            group_id: GroupId::generate(),
            intent: Intent::Run,
            phase: Phase::Ready,
            runtime: None,
            runtime_at: None,
        };
        assert!(matches!(
            summarize("", Vec::new(), vec![instance], Timestamp::now()),
            Err(error) if error.code == ErrorCode::Conflict
        ));
    }

    #[test]
    fn overview_renders_link_occupancy_and_distinguishes_zero_from_missing() {
        let group = GroupId::generate();
        let id = InstanceId::generate();
        let now: Timestamp = "2026-01-03T03:04:05Z".parse().unwrap();
        let render = |phase: &str, runtime: Value| {
            let group_data = serde_json::from_value(json!({
                "id":group, "name":"Lobby", "environment":"preview",
                "policy":{"fixed":{"replicas":1}}
            }))
            .unwrap();
            let instance = serde_json::from_value(json!({
                "id":id, "group_id":group, "intent":"run", "phase":phase,
                "runtime":runtime, "runtime_at":now,
            }))
            .unwrap();
            let rows = summarize("Island", vec![group_data], vec![instance], now).unwrap();
            dioxus::ssr::render_element(rsx! { GroupTable { rows } })
        };
        let report = |phase: &str, connections: u32| {
            json!({
                "phase":phase, "connections":connections,
                "metrics":{"tick_count":100, "tps_milli":19_900}
            })
        };
        let online = render("allocated", report("serving", 1));
        for label in [
            "Island · preview",
            "Lobby",
            &id.to_string(),
            "1 Allocated",
            "Serving",
            "Players online · 1",
            "1 player",
            "19.9 TPS",
            "03:04:05 UTC",
        ] {
            assert!(online.contains(label), "missing {label}");
        }
        let idle = render("ready", report("ready", 0));
        assert!(idle.contains("Players online · 0") && idle.contains("0 players"));
        let missing = render("ready", Value::Null);
        assert!(missing.contains("No current server report"));
        assert!(missing.contains("Players online · —") && !missing.contains("0 players"));
    }

    #[test]
    fn summary_includes_capacity_location_and_observed_phases() {
        let rows = sample(
            json!({"fixed":{"replicas":3}}),
            Value::Null,
            Timestamp::now(),
        );
        let html = dioxus::ssr::render_element(rsx! { GroupTable { rows } });
        for label in [
            "Running servers · 2 / 3 desired",
            "Harbour",
            "Island · preview",
            "1 Ready",
            "2 Allocated",
            "1 Starting",
            "1 Failed",
            "1 Stopped",
            "Instance states",
        ] {
            assert!(html.contains(label), "missing {label}");
        }
        assert!(!html.contains("Unavailable"));
    }

    #[test]
    fn pagination_keeps_totals_for_all_groups_in_scope() {
        let rows: Vec<_> = (0..=ROWS_PER_PAGE)
            .map(|index| Row {
                id: GroupId::generate(),
                name: format!("Group {index}"),
                location: "preview".into(),
                desired: 1,
                counts: Counts::default(),
            })
            .collect();
        let html = dioxus::ssr::render_element(rsx! { GroupTable { rows } });
        for label in [
            "Running servers · 0 / 26 desired",
            "Groups 1–25 of 26",
            "Group 24",
            "No instances",
            "Next",
        ] {
            assert!(html.contains(label), "missing {label}");
        }
        assert!(!html.contains("Group 25"));
    }
}
