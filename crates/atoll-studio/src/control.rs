//! Control-plane summaries. Read only the fields needed for the overview,
//! leaving placement details and transition histories out of the view model.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{
    ApiError, CallRequest, ErrorCode, GroupId, InstanceId, NetworkId, Page, Timestamp,
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, Choice, EmptyKind, EmptyState, Glyph,
    InstanceCard, InstanceRole, InstanceSnapshot, ReadState, Skeleton, StatTile, Status,
    StatusPill, Tabs, Tag, TagTone, TopologyGraph, TopologyNode, format_number,
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Route, live, overview::reading, workspace::Session};

// Keep installation-wide refreshes bounded even on a large installation.
const NETWORKS_PER_PAGE: usize = 4;
const ROWS_PER_PAGE: usize = 25;

/// Read a complete registry list. Partial pages never become live totals.
pub(super) async fn list<T: DeserializeOwned>(
    client: &Client,
    operation: &str,
    input: Value,
) -> Result<Vec<T>, ApiError> {
    collect_pages(input, async |call| {
        let response = client.invoke::<Vec<T>>(operation, call).await?;
        Ok(Page {
            items: response.output,
            next_cursor: response.next_cursor,
        })
    })
    .await
}

/// A continuation expires after five minutes and can also become invalid on
/// restart. Never combine pages from different results or retry indefinitely.
/// This is only for reads, never for a plan or apply.
pub(crate) async fn collect_pages<T>(
    input: Value,
    mut read: impl AsyncFnMut(&CallRequest) -> Result<Page<T>, ApiError>,
) -> Result<Vec<T>, ApiError> {
    let mut call = CallRequest {
        input,
        ..CallRequest::default()
    };
    let mut rows = Vec::new();
    let mut restarted = false;
    loop {
        let page = match read(&call).await {
            Err(error)
                if call.cursor.is_some()
                    && !restarted
                    && (error.code == ErrorCode::Conflict
                        || error.code == ErrorCode::Forbidden
                            && error.field_paths().contains(&"cursor")) =>
            {
                rows.clear();
                call.cursor = None;
                restarted = true;
                continue;
            }
            result => result?,
        };
        rows.extend(page.items);
        let Some(next) = page.next_cursor else {
            return Ok(rows);
        };
        if call.cursor.as_ref() == Some(&next) {
            return Err(ApiError::new(ErrorCode::Conflict, "Repeated list cursor"));
        }
        // Sparse filters may yield an empty page with a valid continuation.
        call.cursor = Some(next);
    }
}

#[derive(Deserialize)]
struct Group {
    id: GroupId,
    name: String,
    environment: String,
    kind: Option<String>,
    policy: Policy,
    target: Option<u32>,
    manual: Option<Override>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Policy {
    Fixed { replicas: u32 },
    ReadyBuffer { ready: u32, max: u32 },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub(crate) struct Override {
    pub(crate) replicas: u32,
    pub(crate) expires_at: Timestamp,
}

/// Fallback for snapshots from older controllers. Mirrors the rules in
/// crates/atoll-control/src/planner.rs: an unexpired override wins, a ready
/// buffer adds idle replicas to allocated ones up to its ceiling.
pub(crate) fn desired(
    policy: Policy,
    manual: Option<Override>,
    allocated: u32,
    now: Timestamp,
) -> u32 {
    match manual.filter(|m| m.expires_at > now) {
        Some(target) => target.replicas,
        None => match policy {
            Policy::Fixed { replicas } => replicas,
            Policy::ReadyBuffer { ready, max } => ready.saturating_add(allocated).min(max),
        },
    }
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Instance {
    pub(crate) id: InstanceId,
    pub(crate) group_id: GroupId,
    pub(crate) intent: Intent,
    pub(crate) phase: Phase,
    pub(crate) runtime: Option<Runtime>,
    pub(crate) runtime_at: Option<Timestamp>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Runtime {
    pub(crate) phase: RuntimePhase,
    pub(crate) connections: Option<u32>,
    pub(crate) metrics: Metrics,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuntimePhase {
    Preparing,
    Ready,
    Serving,
    Draining,
    Saving,
    Stopped,
    Failed,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Metrics {
    pub(crate) tps_milli: u32,
    pub(crate) tick_count: u64,
    pub(crate) rss_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Intent {
    Run,
    Drain,
    Stop,
}

impl Instance {
    // The planner counts these replicas toward the desired total.
    pub(crate) fn running(&self) -> bool {
        self.intent == Intent::Run && matches!(self.phase, Phase::Ready | Phase::Allocated)
    }

    // The phase is the controller's last accepted transition. A ready replica
    // is healthy only while it should run and a current report confirms that it
    // accepts players. A lost monitor or an expired lease leaves it unknown.
    pub(crate) fn status(&self) -> Status {
        let assigned = self.phase.status();
        if assigned != Status::Healthy {
            return assigned;
        }
        let Some(runtime) = &self.runtime else {
            return Status::Unknown;
        };
        match runtime.phase {
            RuntimePhase::Ready | RuntimePhase::Serving if self.intent == Intent::Run => {
                Status::Healthy
            }
            RuntimePhase::Preparing => Status::Starting,
            RuntimePhase::Stopped => Status::Offline,
            RuntimePhase::Failed => Status::Failed,
            RuntimePhase::Ready
            | RuntimePhase::Serving
            | RuntimePhase::Draining
            | RuntimePhase::Saving => Status::Syncing,
        }
    }

    // A shutdown the controller requested but the replica has not confirmed.
    pub(crate) fn request(&self) -> Option<&'static str> {
        if self.phase.terminal() {
            return None;
        }
        match self.intent {
            Intent::Run => None,
            Intent::Drain => Some("Drain requested"),
            Intent::Stop => Some("Stop requested"),
        }
    }
}

// Name the confirmed state only where it differs from the assignment phase.
pub(crate) fn state_label(phase_label: String, phase: Phase, status: Status) -> String {
    if status == phase.status() {
        phase_label
    } else {
        format!("{phase_label} · {status:?}")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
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
    pub(crate) fn terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }

    pub(crate) fn status(self) -> Status {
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
    phases: BTreeMap<(Phase, Status), u32>,
    instances: Vec<Instance>,
}

#[derive(Clone, PartialEq)]
struct Row {
    id: GroupId,
    name: String,
    location: String,
    role: Option<InstanceRole>,
    desired: u32,
    counts: Counts,
}

// Workload categories are part of group.list. Keep unknown kinds in the
// capacity table without inventing a role for the topology.
pub(crate) fn workload(kind: &str) -> Option<InstanceRole> {
    Some(match kind {
        "proxy" => InstanceRole::Proxy,
        "lobby" => InstanceRole::Lobby,
        "limbo" => InstanceRole::Queue,
        "game" | "arena" | "survival" => InstanceRole::Game,
        "build" => InstanceRole::Build,
        "dev" => InstanceRole::Dev,
        _ => return None,
    })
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
        *group
            .phases
            .entry((instance.phase, instance.status()))
            .or_default() += 1;
        group.running += u32::from(instance.running());
        group.allocated += u32::from(instance.running() && instance.phase == Phase::Allocated);
        group.instances.push(instance);
    }
    let mut rows = Vec::with_capacity(groups.len());
    for group in groups {
        let counts = counts.remove(&group.id).unwrap_or_default();
        // A current controller already accounted for queues and scheduled capacity.
        let desired = group
            .target
            .unwrap_or_else(|| desired(group.policy, group.manual, counts.allocated, now));
        let location = if network_name.is_empty() {
            group.environment
        } else {
            format!("{network_name} · {}", group.environment)
        };
        rows.push(Row {
            id: group.id,
            name: group.name,
            location,
            role: group.kind.as_deref().and_then(workload),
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
                live::wait_until_visible().await;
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
                EmptyState { title: "Network read access required", kind: EmptyKind::MissingAccess, compact: true,
                    guidance: "Ask an administrator for network read access to see groups and instances." }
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
                        Alert { title: "Network list unavailable", body: message.clone(), tone: AlertTone::Danger,
                            actions: rsx! { Button { label: "Retry network list", on_press: move |_| reload_networks.restart(), icon: Glyph::Retry } } }
                    }
                };
            }
            ReadState::Empty => Vec::new(),
        }
    };
    if targets.is_empty() {
        return rsx! {
            Card { title: "Server groups",
                EmptyState { title: "No networks yet", kind: EmptyKind::FirstUse, compact: true, illustration: true,
                    guidance: "Set up a network before adding server groups.",
                    action: rsx! {
                        if allowed("network.create") {
                            Button { label: "Create network", icon: Glyph::Plus, variant: ButtonVariant::Game,
                                href: Route::operations(None, "network.create".into()).to_string(), shell_link: true }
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
            tag: rsx! { Tag { label: "Infrastructure", tone: TagTone::Blue } },
            action: rsx! {
                div { class: "ui-row",
                    if stale || matches!(rows, ReadState::Failed { .. }) {
                        Button { label: "Retry", icon: Glyph::Retry, disabled: suspended, on_press: move |_| attempt += 1 }
                    }
                    if network.is_none() && network_count > 1 {
                        Button { label: "Choose network", icon: Glyph::Servers, on_press: switch_network }
                    }
                }
            },
            if network_count > NETWORKS_PER_PAGE {
                Pager { label: "Networks", page, count: network_count, size: NETWORKS_PER_PAGE,
                    disabled: suspended, on_page: move |index| groups.write().page = index }
            }
            match rows {
                ReadState::Loading if suspended => rsx! { p { "Waiting for live updates to resume." } },
                ReadState::Loading => rsx! { Loading {} },
                ReadState::Failed { message } => rsx! {
                    Alert { tone: AlertTone::Danger, title: "Server groups unavailable", body: message.clone() }
                },
                ReadState::Empty => rsx! {
                    EmptyState {
                        title: if network_count > NETWORKS_PER_PAGE { "No server groups on this page" } else { "No server groups yet" },
                        kind: EmptyKind::FirstUse, compact: true,
                        guidance,
                        action: rsx! {
                            if can_create && create_in.is_some() {
                                Button { label: "Create group", icon: Glyph::Plus, variant: ButtonVariant::Game,
                                    href: Route::operations(create_in, "group.create".into()).to_string(), shell_link: true }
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
            span { class: "ui-caption", role: "status", "{label} {format_number(start + 1)}–{format_number(end)} of {format_number(count)}" }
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
    total.map_or_else(|| "—".into(), format_number)
}

fn observation(runtime: &Runtime, at: Option<Timestamp>) -> Element {
    let occupancy = match runtime.connections {
        Some(1) => "1 player".into(),
        Some(n) => format!("{} players", format_number(n)),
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
    let status = instance.status();
    let label = if single {
        format!("1 {phase:?}")
    } else {
        format!("{phase:?}")
    };
    rsx! {
        div { class: "studio-instance",
            div { class: "ui-row",
                StatusPill { status, label: state_label(label, phase, status) }
                code { "{instance.id}" }
            }
            if let Some(request) = instance.request() {
                span { class: "ui-caption", "{request}" }
            }
            if let Some(runtime) = &instance.runtime {
                {observation(runtime, instance.runtime_at)}
            } else if !phase.terminal() {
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
                for ((phase, status), count) in &counts.phases {
                    StatusPill { key: "{phase:?}-{status:?}", status: *status,
                        label: state_label(format!("{} {phase:?}", format_number(count)), *phase, *status) }
                }
            }
            details { class: "ui-disclosure",
                summary { "View {format_number(instances.len())} instances" }
                for instance in instances {
                    div { key: "{instance.id}", {instance_state(instance, false)} }
                }
            }
        },
    }
}

// An instance report measures occupancy, never player transfers. Keep the
// diagram in inventory mode and inspect one replica without another read.
#[component]
fn ServerTopology(rows: Vec<Row>) -> Element {
    let mut selected = use_signal(|| None::<String>);
    let mut view = use_signal(|| "topology".to_owned());
    let mut replicas = Vec::new();
    for row in &rows {
        let Some(role) = row.role else { continue };
        for instance in &row.counts.instances {
            let id = instance.id.to_string();
            let suffix = &id[id.len().saturating_sub(6)..];
            let node = TopologyNode {
                label: format!("{} · {suffix}", row.name),
                id,
                role,
                status: instance.status(),
            };
            replicas.push((node, instance, row.location.as_str()));
        }
    }
    let Some(first) = replicas.first() else {
        return rsx! {};
    };
    let multiple = replicas.len() > 1;
    let panel = if multiple && view.read().as_str() == "cards" {
        rsx! {
            div { class: "ui-instance-cards",
                for (node, instance, location) in &replicas {
                    {server_card(node, instance, location)}
                }
            }
        }
    } else {
        let current = selected.read();
        let (node, instance, location) = replicas
            .iter()
            .find(|(node, ..)| current.as_ref() == Some(&node.id))
            .unwrap_or(first);
        let id = node.id.clone();
        let inspector = server_card(node, instance, location);
        rsx! {
            div { class: "studio-topology",
                TopologyGraph { id: "server-topology", title: "Server topology", period: "Instances by workload",
                    nodes: replicas.into_iter().map(|(node, ..)| node).collect::<Vec<_>>(),
                    flows: vec![], instances_only: true, show_data: false,
                    selected_id: id, on_select: move |id| selected.set(Some(id)) }
                {inspector}
            }
        }
    };
    if !multiple {
        return panel;
    }
    rsx! {
        Tabs { id: "server-views", label: "Server views", selected: view(),
            tabs: vec![Choice::new("topology", "Topology"), Choice::new("cards", "Cards")],
            on_select: move |key| view.set(key),
            {panel}
        }
    }
}

fn server_card(node: &TopologyNode, instance: &Instance, location: &str) -> Element {
    let runtime = instance.runtime.as_ref();
    let snapshot = InstanceSnapshot {
        id: node.id.clone(),
        name: node.label.clone(),
        role: node.role,
        region: String::new(),
        status: node.status,
        players: runtime.and_then(|sample| sample.connections).map(u64::from),
        tps: runtime
            .filter(|r| r.metrics.tick_count >= 2)
            .map(|r| f64::from(r.metrics.tps_milli) / 1000.0),
        memory_percent: None,
        cpu_percent: None,
        uptime_seconds: None,
        actions: vec![],
        actions_disabled: None,
    };
    rsx! {
        InstanceCard { key: "{node.id}", id: "server-card-{node.id}", compact: true, instance: snapshot, on_action: |_| {},
            footer: rsx! {
                div { class: "studio-instance",
                    span { class: "ui-caption", "{location}" }
                    code { "{instance.id}" }
                    div { class: "ui-row",
                        span { "Assignment · {instance.phase:?}" }
                        if let Some(request) = instance.request() {
                            span { "{request}" }
                        }
                        if let Some(report) = runtime {
                            span { "Runtime · {report.phase:?}" }
                        } else if !instance.phase.terminal() {
                            span { "No current server report" }
                        }
                        if let Some(at) = instance.runtime_at {
                            time { class: "ui-caption", datetime: "{at}", title: "{at}",
                                {at.into_jiff().strftime("%H:%M:%S UTC").to_string()} }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn GroupTable(rows: Vec<Row>) -> Element {
    let mut page = use_signal(|| 0usize);
    let index = page().min(rows.len().saturating_sub(1) / ROWS_PER_PAGE);
    let running = format_number(
        rows.iter()
            .map(|r| u64::from(r.counts.running))
            .sum::<u64>(),
    );
    let desired = format_number(rows.iter().map(|r| u64::from(r.desired)).sum::<u64>());
    let online = players(rows.iter().flat_map(|r| &r.counts.instances));
    // The planner counts a ready assignment even after its reports stop.
    let unconfirmed = rows
        .iter()
        .flat_map(|r| &r.counts.instances)
        .filter(|i| i.running() && i.runtime.is_none())
        .count();
    let capacity = if unconfirmed == 0 {
        "Running of desired servers".to_owned()
    } else {
        format!(
            "Running of desired · {} unconfirmed",
            format_number(unconfirmed)
        )
    };
    // A dash is not a measured zero. Keep it as the reading and say why.
    let coverage = if online == "—" {
        "No complete player count"
    } else {
        "Reported by running instances"
    };
    let visible = &rows[index * ROWS_PER_PAGE..rows.len().min((index + 1) * ROWS_PER_PAGE)];
    rsx! {
        div { class: "ui-stack studio-groups",
            div { class: "studio-metrics", role: "group", aria_label: "Server group totals",
                StatTile { label: "Players online", reading: reading(online, coverage) }
                StatTile { label: "Running servers", reading: reading(format!("{running} / {desired}"), &capacity) }
            }
            p { class: "ui-caption", "A dash means no complete player count. TPS measures ticks per second." }
            ServerTopology { key: "{index}", rows: visible.to_vec() }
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
                        for row in visible {
                            tr { key: "{row.id}",
                                th { scope: "row",
                                    "{row.name}"
                                    span { class: "ui-caption", "{row.location}" }
                                    details { class: "ui-disclosure",
                                        summary { "Instance states" }
                                        {phases(&row.counts)}
                                    }
                                }
                                td { "data-numeric": "true", "{format_number(row.counts.running)} / {format_number(row.desired)}" }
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

    #[tokio::test]
    async fn a_refused_cursor_restarts_without_old_rows_and_keeps_the_filter() {
        use atoll_types::Cursor;
        for code in [ErrorCode::Conflict, ErrorCode::Forbidden] {
            let mut refused = ApiError::new(code, "Start again.");
            refused.details = json!({"path":"cursor"});
            let mut replies = [
                Ok(Page {
                    items: vec![1],
                    next_cursor: Some(Cursor::new("old")),
                }),
                Err(refused),
                Ok(Page {
                    items: vec![],
                    next_cursor: Some(Cursor::new("new")),
                }),
                Ok(Page {
                    items: vec![2],
                    next_cursor: None,
                }),
            ]
            .into_iter();
            let mut cursors = Vec::new();
            let rows = collect_pages(json!({"filter":"open"}), async |call| {
                assert_eq!(call.input, json!({"filter":"open"}));
                cursors.push(call.cursor.clone());
                replies.next().unwrap()
            })
            .await
            .unwrap();
            assert_eq!(rows, [2]);
            assert_eq!(
                cursors,
                [
                    None,
                    Some(Cursor::new("old")),
                    None,
                    Some(Cursor::new("new"))
                ]
            );
        }
    }

    #[tokio::test]
    async fn a_list_restarts_at_most_once_and_never_on_lost_access() {
        use atoll_types::Cursor;
        for (code, expected) in [
            (ErrorCode::Conflict, 2),
            (ErrorCode::Forbidden, 1),
            (ErrorCode::Unauthorized, 1),
            (ErrorCode::RateLimited, 1),
        ] {
            let mut starts = 0;
            let error = collect_pages(json!({}), async |call| {
                if call.cursor.is_some() {
                    return Err(ApiError::new(code, "No more pages."));
                }
                starts += 1;
                assert!(starts <= expected);
                Ok(Page {
                    items: vec![1],
                    next_cursor: Some(Cursor::new("next")),
                })
            })
            .await
            .unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(starts, expected);
        }
    }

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
        assert_eq!(row.counts.phases[&(Phase::Allocated, Status::Unknown)], 2);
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

    // The markup of one StatTile, from its label to the end of its reading.
    fn tile<'a>(html: &'a str, label: &str) -> &'a str {
        let (_, rest) = html
            .split_once(&format!(">{label}</h3>"))
            .unwrap_or_else(|| panic!("missing tile {label}"));
        rest.split_once("</section>").map_or(rest, |(tile, _)| tile)
    }

    #[test]
    fn overview_renders_link_occupancy_and_distinguishes_zero_from_missing() {
        let group = GroupId::generate();
        let id = InstanceId::generate();
        let now: Timestamp = "2026-01-03T03:04:05Z".parse().unwrap();
        let render = |phase: &str, runtime: Value| {
            let group_data = serde_json::from_value(json!({
                "id":group, "name":"Lobby", "environment":"preview", "kind":"lobby",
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
            "1 player",
            "19.9 TPS",
            "03:04:05 UTC",
        ] {
            assert!(online.contains(label), "missing {label}");
        }
        assert!(tile(&online, "Players online").contains(">1<"));
        let idle = render("ready", report("ready", 0));
        assert!(tile(&idle, "Players online").contains(">0<") && idle.contains("0 players"));
        let busy = render("allocated", report("serving", 1234));
        let inspector = busy.split_once("id=\"server-card-").unwrap().1;
        let card = inspector.split_once("</footer>").unwrap().0;
        for cue in [
            "Healthy",
            "1,234",
            "19.9",
            "Assignment · Allocated",
            "Runtime · Serving",
        ] {
            assert!(card.contains(cue), "missing {cue}");
        }
        assert!(!busy.contains("Player transfers"));
        let missing = render("ready", Value::Null);
        assert!(missing.contains("No current server report"));
        let unknown = tile(&missing, "Players online");
        assert!(unknown.contains(">—<") && unknown.contains("No complete player count"));
        assert!(!missing.contains("0 players"));
        let capacity = tile(&missing, "Running servers");
        assert!(capacity.contains(">1 / 1<") && capacity.contains("1 unconfirmed"));
        let card = missing.split_once("id=\"server-card-").unwrap().1;
        let card = card.split_once("</footer>").unwrap().0;
        assert!(card.contains(">Unknown<") && card.contains("No current server report"));
        assert!(!missing.contains("Healthy") && missing.contains("1 Ready · Unknown"));
    }

    fn replica(intent: &str, phase: &str, runtime: Option<&str>) -> Instance {
        let runtime = runtime.map(|phase| {
            json!({"phase":phase, "connections":3, "metrics":{"tick_count":100, "tps_milli":20_000}})
        });
        serde_json::from_value(json!({
            "id":InstanceId::generate(), "group_id":GroupId::generate(), "intent":intent,
            "phase":phase, "runtime":runtime, "runtime_at":runtime.as_ref().map(|_| Timestamp::now()),
        }))
        .unwrap()
    }

    #[test]
    fn only_a_current_report_from_a_running_replica_is_healthy() {
        for (intent, phase, runtime, status) in [
            ("run", "allocated", Some("serving"), Status::Healthy),
            ("run", "ready", Some("ready"), Status::Healthy),
            ("run", "ready", None, Status::Unknown),
            ("stop", "ready", None, Status::Unknown),
            ("drain", "allocated", Some("serving"), Status::Syncing),
            ("run", "ready", Some("draining"), Status::Syncing),
            ("run", "ready", Some("stopped"), Status::Offline),
            ("run", "allocated", Some("failed"), Status::Failed),
            ("run", "starting", Some("preparing"), Status::Starting),
            ("stop", "stopped", None, Status::Offline),
        ] {
            let instance = replica(intent, phase, runtime);
            assert_eq!(instance.status(), status, "{intent} {phase} {runtime:?}");
        }
        assert!(replica("run", "ready", None).running());
        assert!(!replica("stop", "ready", None).running());
        assert_eq!(replica("stop", "stopped", None).request(), None);
    }

    // An unclean stop can leave a stopping lobby in its last accepted phase
    // with no monitor to confirm the exit. It is neither running nor healthy.
    #[test]
    fn a_requested_stop_without_a_report_is_neither_running_nor_healthy() {
        let group = GroupId::generate();
        let lobby = serde_json::from_value(json!({
            "id":group, "name":"Lobby", "environment":"preview", "kind":"lobby",
            "policy":{"fixed":{"replicas":1}}
        }))
        .unwrap();
        let instance = Instance {
            group_id: group,
            ..replica("stop", "ready", None)
        };
        let rows = summarize("Island", vec![lobby], vec![instance], Timestamp::now()).unwrap();
        let html = dioxus::ssr::render_element(rsx! { GroupTable { rows } });
        let capacity = tile(&html, "Running servers");
        assert!(capacity.contains(">0 / 1<") && capacity.contains("Running of desired servers"));
        let card = html.split_once("id=\"server-card-").unwrap().1;
        let card = card.split_once("</footer>").unwrap().0;
        for cue in [
            ">Unknown<",
            "Assignment · Ready",
            "Stop requested",
            "No current server report",
        ] {
            assert!(card.contains(cue), "missing {cue}");
        }
        assert!(!html.contains("Healthy"));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn topology_selection_and_cards_share_the_same_replicas() {
        let mut dom = VirtualDom::new(|| {
            let mut rows = sample(
                json!({"fixed":{"replicas":3}}),
                Value::Null,
                Timestamp::now(),
            );
            rows[0].role = Some(InstanceRole::Lobby);
            // The graph orders peers by ID. Make the second peer deterministic.
            let peers = &mut rows[0].counts.instances;
            let mut ids = peers.iter().map(|instance| instance.id).collect::<Vec<_>>();
            ids.sort_unstable();
            for (peer, id) in peers.iter_mut().zip(ids) {
                peer.id = id;
            }
            rsx! { GroupTable { rows } }
        });
        let mount = dom.rebuild_to_vec();
        let html = dioxus::ssr::render(&dom);
        assert_eq!(html.matches("class=\"ui-instance-card\"").count(), 1);
        crate::route_tests::click(&mut dom, &mount, "server-topology-node-1");
        let selected = dioxus::ssr::render(&dom);
        assert!(selected.contains("Assignment · Allocated"));
        crate::route_tests::click(&mut dom, &mount, "server-views-tab-cards");
        let grid = dioxus::ssr::render(&dom);
        assert_eq!(grid.matches("class=\"ui-instance-card\"").count(), 6);
        assert!(grid.contains("Assignment · Ready") && grid.contains("Assignment · Failed"));
    }

    #[test]
    fn summary_includes_capacity_location_and_observed_phases() {
        let rows = sample(
            json!({"fixed":{"replicas":3}}),
            Value::Null,
            Timestamp::now(),
        );
        let html = dioxus::ssr::render_element(rsx! { GroupTable { rows } });
        assert!(tile(&html, "Running servers").contains(">2 / 3<"));
        for label in [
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
                role: None,
                desired: 1,
                counts: Counts::default(),
            })
            .collect();
        let html = dioxus::ssr::render_element(rsx! { GroupTable { rows } });
        assert!(tile(&html, "Running servers").contains(">0 / 26<"));
        for label in ["Groups 1–25 of 26", "Group 24", "No instances", "Next"] {
            assert!(html.contains(label), "missing {label}");
        }
        assert!(!html.contains("Group 25"));
    }
}
