//! Group list and detail: replicas, capacity by state, idle seats, cost and
//! scaling through a reviewed plan.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, Card, Choice, DataTable, EmptyKind, EmptyState, Glyph, Modal, ModalKind,
    NumberField, ReadState, RowAction, Scope, Select, StatTile, Status, StatusPill, TableCell,
    TableColumn, TableIntent, TableRow, Tag, TagTone, format_number, format_quantity,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ChangeDialog, GroupInfo, Proposal, Replica, failure, read, scaling::Scaling, short};
use crate::{
    Route,
    control::{self, Phase, Policy},
    live,
    overview::reading,
    workspace::Session,
};

/// One group with the replicas `instance.list` returned for it.
#[derive(Clone, PartialEq)]
pub(crate) struct GroupRow {
    pub group: GroupInfo,
    pub replicas: Vec<Replica>,
    pub desired: u32,
}

impl GroupRow {
    pub(crate) fn new(group: GroupInfo, replicas: Vec<Replica>, now: Timestamp) -> Self {
        let allocated = replicas
            .iter()
            .filter(|r| r.running() && r.base.phase == Phase::Allocated)
            .count() as u32;
        let desired = group
            .target
            .unwrap_or_else(|| control::desired(group.policy, group.manual, allocated, now));
        Self {
            group,
            replicas,
            desired,
        }
    }

    fn running(&self) -> u32 {
        self.replicas.iter().filter(|r| r.running()).count() as u32
    }

    /// Free seats on replicas with a current ready report. Unknown when any
    /// healthy replica lacks a player count.
    pub(crate) fn idle_seats(&self) -> Option<u64> {
        let mut total = 0u64;
        for replica in self
            .replicas
            .iter()
            .filter(|r| r.status() == Status::Healthy)
        {
            let used = replica.connections()?;
            total += u64::from(self.group.capacity.players.saturating_sub(used));
        }
        Some(total)
    }

    fn players(&self) -> Option<u64> {
        let mut total = 0u64;
        for replica in self.replicas.iter().filter(|r| !r.base.phase.terminal()) {
            total += u64::from(replica.connections()?);
        }
        Some(total)
    }

    /// Healthy only when enough replicas report that they accept players.
    pub(crate) fn status(&self) -> Status {
        let healthy = self
            .replicas
            .iter()
            .filter(|r| r.status() == Status::Healthy)
            .count() as u32;
        let failed = self.replicas.iter().any(|r| r.status() == Status::Failed);
        if self.desired == 0 && self.replicas.iter().all(|r| !r.active()) {
            Status::Offline
        } else if healthy >= self.desired && !failed {
            Status::Healthy
        } else if self.replicas.iter().any(|r| r.status() == Status::Starting) {
            Status::Starting
        } else {
            Status::Degraded
        }
    }

    /// Lifecycle counts with the shared health rule, e.g. "2 Ready".
    pub(crate) fn by_state(&self) -> BTreeMap<(Phase, Status), u32> {
        let mut counts = BTreeMap::new();
        for replica in &self.replicas {
            *counts
                .entry((replica.base.phase, replica.status()))
                .or_default() += 1;
        }
        counts
    }
}

fn policy(group: &GroupInfo) -> String {
    let base = match group.policy {
        Policy::Fixed { replicas } => format!(
            "Fixed · {}",
            format_quantity(replicas as usize, "replica", "replicas")
        ),
        Policy::ReadyBuffer { ready, max } => format!(
            "Ready buffer · {} idle, at most {}",
            format_number(ready),
            format_number(max)
        ),
    };
    match group.manual {
        Some(manual) if manual.expires_at > Timestamp::now() => format!(
            "{base} · override {} until {}",
            format_number(manual.replicas),
            manual.expires_at
        ),
        _ => base,
    }
}

fn map<T, U>(state: &ReadState<T>, f: impl FnOnce(&T) -> U) -> ReadState<U> {
    match state {
        ReadState::Loading => ReadState::Loading,
        ReadState::Empty => ReadState::Empty,
        ReadState::Ready(data) => ReadState::Ready(f(data)),
        ReadState::Stale { data, last_updated } => ReadState::Stale {
            data: f(data),
            last_updated: last_updated.clone(),
        },
        ReadState::Failed { message } => ReadState::Failed {
            message: message.clone(),
        },
    }
}

fn optional(value: Option<u64>) -> String {
    value.map_or_else(|| "—".into(), format_number)
}

async fn load_rows(client: &Client, network: NetworkId) -> Result<Vec<GroupRow>, ApiError> {
    let input = json!({"network_id": network});
    let groups = control::list::<GroupInfo>(client, "group.list", input.clone()).await?;
    let mut replicas = control::list::<Replica>(client, "instance.list", input).await?;
    let now = Timestamp::now();
    let mut rows: Vec<_> = groups
        .into_iter()
        .map(|group| {
            let own = replicas
                .extract_if(.., |r| r.base.group_id == group.id)
                .collect();
            GroupRow::new(group, own, now)
        })
        .collect();
    rows.sort_by(|a, b| a.group.name.cmp(&b.group.name));
    Ok(rows)
}

// A transient outage may leave the last reading on screen. Loss of access
// must also remove the network's previous placement diagnostics.
pub(super) fn refresh_failed<T>(
    previous: ReadState<T>,
    updated: &str,
    error: &ApiError,
) -> ReadState<T> {
    if matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound) {
        return ReadState::Failed {
            message: failure(error),
        };
    }
    match previous {
        ReadState::Ready(data) | ReadState::Stale { data, .. } => ReadState::Stale {
            data,
            last_updated: updated.to_owned(),
        },
        _ => ReadState::Failed {
            message: failure(error),
        },
    }
}

fn allowed(session: &Session, name: &str) -> bool {
    session.catalog.read().iter().any(|op| op.name == name)
}

#[component]
fn ChooseNetwork() -> Element {
    let session = use_context::<Session>();
    rsx! {
        Card { title: "Server groups",
            EmptyState { kind: EmptyKind::FirstUse, title: "Choose a network", compact: true,
                guidance: "Server groups belong to one network. Choose it to see groups, instances and logs.",
                action: rsx! { Button { label: "Choose network", icon: Glyph::Servers, on_press: session.switch_network } } }
        }
    }
}

#[component]
fn MissingAccess() -> Element {
    rsx! {
        Card { title: "Server groups",
            EmptyState { title: "Network read access required", kind: EmptyKind::MissingAccess, compact: true,
                guidance: "Ask an administrator for network read access to see groups and instances." }
        }
    }
}

/// `/groups`: every group of the selected network.
#[component]
pub(crate) fn GroupsScreen() -> Element {
    let session = use_context::<Session>();
    let Some(network) = session.network else {
        return rsx! { ChooseNetwork {} };
    };
    if !allowed(&session, "group.list") || !allowed(&session, "instance.list") {
        return rsx! { MissingAccess {} };
    }
    let client = session.client;
    let expired = session.expired;
    let mut rows = use_signal(|| ReadState::<Vec<GroupRow>>::Loading);
    let mut updated = use_signal(String::new);
    use_future(move || async move {
        loop {
            match load_rows(&client(), network).await {
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Ok(data) => {
                    updated.set(live::now());
                    rows.set(if data.is_empty() {
                        ReadState::Empty
                    } else {
                        ReadState::Ready(data)
                    });
                }
                Err(error) => {
                    let previous = rows.peek().clone();
                    rows.set(refresh_failed(previous, &updated.peek(), &error));
                }
            }
            live::wait(5_000).await;
        }
    });
    rsx! {
        GroupsPanel { network, rows: rows(), can_create: allowed(&session, "group.create") }
    }
}

fn release_warning(group: &GroupInfo) -> Element {
    let Some(blocked) = group.content.as_ref().and_then(|c| c.blocked.as_ref()) else {
        return rsx! {};
    };
    let title = if blocked.retrying {
        format!(
            "{} cannot load the release yet. The host will retry.",
            group.name
        )
    } else {
        format!("{} cannot load the release", group.name)
    };
    rsx! {
        atoll_ui::Alert { tone: atoll_ui::AlertTone::Warning, title, body: blocked.message.clone() }
    }
}

/// Presentational group list.
#[component]
pub(crate) fn GroupsPanel(
    network: NetworkId,
    rows: ReadState<Vec<GroupRow>>,
    can_create: bool,
) -> Element {
    let data = match &rows {
        ReadState::Ready(data) | ReadState::Stale { data, .. } => data.as_slice(),
        _ => &[],
    };
    let running: u64 = data.iter().map(|r| u64::from(r.running())).sum();
    let desired: u64 = data.iter().map(|r| u64::from(r.desired)).sum();
    let players = data
        .iter()
        .map(GroupRow::players)
        .sum::<Option<u64>>()
        .filter(|_| !data.is_empty());
    let idle = data
        .iter()
        .map(GroupRow::idle_seats)
        .sum::<Option<u64>>()
        .filter(|_| !data.is_empty());
    let table = map(&rows, |data| {
        data.iter()
            .map(|row| TableRow {
                id: row.group.id.to_string(),
                label: row.group.name.clone(),
                href: Route::group(Some(network), row.group.id).to_string(),
                cells: vec![
                    TableCell::Status(row.status()),
                    TableCell::Text(row.group.environment.clone()),
                    TableCell::Text(format!("Revision {}", row.group.revision)),
                    TableCell::Number(
                        f64::from(row.running()),
                        format!("{} / {}", row.running(), row.desired),
                    ),
                    row.players().map_or(TableCell::Unavailable, |n| {
                        TableCell::Number(n as f64, n.to_string())
                    }),
                    row.idle_seats().map_or(TableCell::Unavailable, |n| {
                        TableCell::Number(n as f64, n.to_string())
                    }),
                ],
                selected: false,
                actions: vec![],
            })
            .collect::<Vec<_>>()
    });
    let column = |label: &str, numeric: bool, secondary: bool| TableColumn {
        label: label.into(),
        numeric,
        secondary,
    };
    rsx! {
        div { class: "ui-stack",
            div { class: "studio-metrics", role: "group", aria_label: "Group totals",
                StatTile { label: "Running servers", reading: reading(format!("{} / {}", format_number(running), format_number(desired)), "Running of desired replicas") }
                StatTile { label: "Players online", reading: reading(optional(players), "A dash means no complete count") }
                StatTile { label: "Idle seats", reading: reading(optional(idle), "Free seats on healthy replicas") }
            }
            for row in data {
                {release_warning(&row.group)}
            }
            DataTable {
                id: "server-groups", title: "Server groups", primary: "Group", shell_links: true,
                columns: vec![
                    column("State", false, false),
                    column("Environment", false, true),
                    column("Template", false, true),
                    column("Running / desired", true, false),
                    column("Players", true, true),
                    column("Idle seats", true, true),
                ],
                rows: table, on_intent: |_| {},
                empty: rsx! {
                    EmptyState { title: "No server groups yet", kind: EmptyKind::FirstUse, compact: true,
                        guidance: "Add a server group to run and scale instances here.",
                        action: rsx! {
                            if can_create {
                                Button { label: "Create group", icon: Glyph::Plus, variant: ButtonVariant::Game, shell_link: true,
                                    href: Route::operations(Some(network), "group.create".into()).to_string() }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// Retained template names. Only the name is shown.
#[derive(Clone, Deserialize)]
struct Template {
    id: atoll_types::TemplateId,
    name: String,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Detail {
    pub row: GroupRow,
    pub template: Option<String>,
    /// Demand and cost from the read-only scaling plan.
    pub(super) scaling: Option<Scaling>,
}

async fn load_detail(
    client: &Client,
    network: NetworkId,
    group: GroupId,
    estimate: bool,
    templates: bool,
) -> Result<Detail, ApiError> {
    let input = json!({"network_id": network, "group_id": group});
    let mut info = read::<GroupInfo>(client, "group.get", &input).await?;
    let replicas = control::list::<Replica>(client, "instance.list", input.clone()).await?;
    let template = if templates {
        control::list::<Template>(client, "template.list", json!({"network_id": network}))
            .await
            .ok()
            .and_then(|list| list.into_iter().find(|t| t.id == info.template_id))
            .map(|t| t.name)
    } else {
        None
    };
    let scaling = if estimate {
        let view = read::<Scaling>(client, "group.scaling.plan", &input).await?;
        info.target = Some(view.plan.target);
        Some(view)
    } else {
        None
    };
    Ok(Detail {
        row: GroupRow::new(info, replicas, Timestamp::now()),
        template,
        scaling,
    })
}

/// `/groups/:group`: one group, its replicas and scaling.
#[component]
pub(crate) fn GroupScreen(group: String) -> Element {
    let session = use_context::<Session>();
    let Some(network) = session.network else {
        return rsx! { ChooseNetwork {} };
    };
    let Ok(group_id) = group.parse::<GroupId>() else {
        return rsx! {
            EmptyState { title: "Unknown group ID", kind: EmptyKind::Unavailable,
                guidance: "Check the link or open the group list.",
                action: rsx! { Button { label: "Open server groups", shell_link: true, href: Route::groups(Some(network)).to_string() } } }
        };
    };
    if !allowed(&session, "group.get") || !allowed(&session, "instance.list") {
        return rsx! { MissingAccess {} };
    }
    let estimate = allowed(&session, "group.scaling.plan");
    let templates = allowed(&session, "template.list");
    // Discard the previous projection and stop its poller on a scope or grant change.
    rsx! { GroupDetail { key: "{network}/{group_id}/{estimate}/{templates}", network, group_id, estimate, templates } }
}

#[component]
fn GroupDetail(network: NetworkId, group_id: GroupId, estimate: bool, templates: bool) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let expired = session.expired;
    let mut detail = use_signal(|| ReadState::<Detail>::Loading);
    let mut updated = use_signal(String::new);
    let mut refresh = use_future(move || async move {
        loop {
            match load_detail(&client(), network, group_id, estimate, templates).await {
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Ok(data) => {
                    updated.set(live::now());
                    detail.set(ReadState::Ready(data));
                }
                Err(error) => {
                    let previous = detail.peek().clone();
                    detail.set(refresh_failed(previous, &updated.peek(), &error));
                }
            }
            live::wait(5_000).await;
        }
    });
    let mut change = use_signal(|| None::<Proposal>);
    let mut scaling = use_signal(|| false);
    let connected = session.connected();
    let scope = move |target: String| Scope {
        network: network.to_string(),
        environment: match &*detail.read() {
            ReadState::Ready(d) | ReadState::Stale { data: d, .. } => {
                d.row.group.environment.clone()
            }
            _ => String::new(),
        },
        target,
    };
    let can_scale = allowed(&session, "group.scale");
    let can_drain = allowed(&session, "instance.drain");
    let can_stop = allowed(&session, "instance.stop");
    let on_action = move |(instance, action): (String, String)| {
        let (ReadState::Ready(data) | ReadState::Stale { data, .. }) = &*detail.peek() else {
            return;
        };
        let Some(replica) = data
            .row
            .replicas
            .iter()
            .find(|r| r.base.id.to_string() == instance)
        else {
            return;
        };
        let stop = action == "stop";
        change.set(Some(Proposal {
            title: format!(
                "{} instance {}",
                if stop { "Stop" } else { "Drain" },
                replica.short()
            ),
            operation: if stop {
                "instance.stop"
            } else {
                "instance.drain"
            },
            input: json!({"network_id": network, "group_id": group_id,
                "instance_id": replica.base.id, "generation": replica.generation}),
            scope: scope(format!("{} · {}", data.row.group.name, replica.short())),
            destructive: stop,
        }));
    };
    let scale_target = match &*detail.read() {
        ReadState::Ready(d) | ReadState::Stale { data: d, .. } => Some(d.row.clone()),
        _ => None,
    };
    rsx! {
        GroupPanel { network, detail: detail(), can_scale, can_drain, can_stop,
            on_scale: move |_| scaling.set(true), on_action }
        if scaling() && let Some(row) = scale_target {
            ScaleDialog { network, row: row.clone(), on_dismiss: move |_| scaling.set(false),
                on_review: move |proposal| { scaling.set(false); change.set(Some(proposal)); },
                scope: scope(row.group.name.clone()) }
        }
        if let Some(proposal) = change() {
            ChangeDialog { client, proposal, connected,
                on_close: move |_| change.set(None),
                on_applied: move |_| refresh.restart() }
        }
    }
}

fn capacity(row: &GroupRow) -> Element {
    rsx! {
        div { class: "ui-row", role: "group", aria_label: "Capacity by state",
            if row.replicas.is_empty() { span { class: "ui-caption", "No instances" } }
            for ((phase, status), count) in row.by_state() {
                StatusPill { key: "{phase:?}-{status:?}", status,
                    label: control::state_label(format!("{} {phase:?}", format_number(count)), phase, status) }
            }
        }
    }
}

/// Presentational group detail.
#[component]
pub(crate) fn GroupPanel(
    network: NetworkId,
    detail: ReadState<Detail>,
    can_scale: bool,
    can_drain: bool,
    can_stop: bool,
    on_scale: EventHandler<()>,
    on_action: EventHandler<(String, String)>,
) -> Element {
    let (data, stamp) = match &detail {
        ReadState::Ready(data) => (data, None),
        ReadState::Stale { data, last_updated } => (data, Some(last_updated.clone())),
        ReadState::Loading => {
            return rsx! { Card { title: "Server group", div { aria_busy: "true", atoll_ui::Skeleton {} atoll_ui::Skeleton {} } } };
        }
        ReadState::Empty => return rsx! { MissingAccess {} },
        ReadState::Failed { message } => {
            return rsx! {
                Card { title: "Server group",
                    atoll_ui::Alert { tone: atoll_ui::AlertTone::Danger, title: "Server group unavailable", body: message.clone() }
                    Button { label: "Open server groups", shell_link: true, href: Route::groups(Some(network)).to_string() }
                }
            };
        }
    };
    let row = &data.row;
    let group = &row.group;
    let template = data
        .template
        .clone()
        .unwrap_or_else(|| short(&group.template_id.to_string()));
    let cost = data.scaling.as_ref().map(Scaling::cost);
    let replicas = row
        .replicas
        .iter()
        .map(|replica| {
            let mut actions = vec![];
            if replica.active() {
                if can_drain {
                    actions.push(RowAction {
                        id: "drain".into(),
                        label: "Drain".into(),
                    });
                }
                if can_stop {
                    actions.push(RowAction {
                        id: "stop".into(),
                        label: "Stop".into(),
                    });
                }
            }
            TableRow {
                id: replica.base.id.to_string(),
                label: replica.short(),
                href: Route::instance(Some(network), group.id, replica.base.id, None, None, None)
                    .to_string(),
                cells: vec![
                    TableCell::Status(replica.status()),
                    TableCell::Text(format!("{:?}", replica.base.phase)),
                    TableCell::Number(replica.generation as f64, replica.generation.to_string()),
                    replica.connections().map_or(TableCell::Unavailable, |n| {
                        TableCell::Number(f64::from(n), n.to_string())
                    }),
                    TableCell::Text(short(&replica.node_id.to_string())),
                ],
                selected: false,
                actions,
            }
        })
        .collect::<Vec<_>>();
    let rows = if replicas.is_empty() {
        ReadState::Empty
    } else {
        ReadState::Ready(replicas)
    };
    let column = |label: &str, numeric: bool, secondary: bool| TableColumn {
        label: label.into(),
        numeric,
        secondary,
    };
    rsx! {
        Card { title: "{group.name}", last_updated: stamp,
            tag: rsx! { Tag { label: group.kind.clone().unwrap_or_else(|| "group".into()), tone: TagTone::Blue } },
            action: rsx! {
                div { class: "ui-row",
                    span { role: "status", StatusPill { status: row.status() } }
                    if can_scale {
                        Button { label: "Scale", icon: Glyph::Servers, variant: ButtonVariant::Primary,
                            on_press: move |_| on_scale.call(()) }
                    }
                }
            },
            div { class: "ui-stack",
                atoll_ui::KeyValue { items: vec![
                    ("Environment".into(), group.environment.clone()),
                    ("Template".into(), format!("{template} · revision {}", group.revision)),
                    ("Policy".into(), policy(group)),
                    ("Seats per replica".into(), format_number(group.capacity.players)),
                ] }
                div { class: "studio-metrics", role: "group", aria_label: "Group capacity",
                    StatTile { label: "Running / desired", reading: reading(format!("{} / {}", format_number(row.running()), format_number(row.desired)), "Replicas the planner counts") }
                    StatTile { label: "Idle capacity", reading: reading(optional(row.idle_seats()), "Free seats on healthy replicas") }
                    StatTile { label: "Estimated cost",
                        reading: match &cost {
                            Some(cost) => reading(cost.clone(), "Incremental monthly cost on current hosts"),
                            None => atoll_ui::Reading::Unavailable { last_updated: "no estimate".into() },
                        } }
                }
                {release_warning(group)}
                if let Some(policy) = &group.placement { {policy.render()} }
                if let Some(view) = &data.scaling { {view.render()} }
                {capacity(row)}
            }
        }
        DataTable {
            id: "group-instances", title: "Instances", primary: "Instance", shell_links: true,
            columns: vec![
                column("State", false, false),
                column("Phase", false, true),
                column("Generation", true, true),
                column("Players", true, false),
                column("Node", false, true),
            ],
            rows,
            on_intent: move |intent| if let TableIntent::Action { row, action } = intent { on_action.call((row, action)); },
            empty: rsx! {
                EmptyState { title: "No instances", kind: EmptyKind::FirstUse, compact: true,
                    guidance: if can_scale { "Scale the group to start replicas." } else { "Replicas appear here once the group is scaled." } }
            },
        }
    }
}

pub(super) fn scale_input(
    network: NetworkId,
    group: &GroupInfo,
    count: u32,
    hours: u64,
    now: Timestamp,
) -> Value {
    let mut input = json!({"network_id": network, "group_id": group.id, "replicas": count});
    if matches!(group.policy, Policy::ReadyBuffer { .. }) {
        let until = now.checked_add(std::time::Duration::from_secs(hours.clamp(1, 24) * 3600));
        input["expires_at"] = json!(until);
    }
    input
}

/// Collect the target and hand an exact proposal to plan review.
#[component]
pub(crate) fn ScaleDialog(
    network: NetworkId,
    row: GroupRow,
    scope: Scope,
    on_dismiss: EventHandler<()>,
    on_review: EventHandler<Proposal>,
) -> Element {
    let group = row.group.clone();
    let (buffer, limit) = match group.policy {
        Policy::Fixed { .. } => (false, 4096),
        Policy::ReadyBuffer { max, .. } => (true, max),
    };
    let mut replicas = use_signal(|| row.desired.to_string());
    let mut hours = use_signal(|| "1".to_owned());
    let parsed = replicas().parse::<u32>().ok().filter(|n| *n <= limit);
    let error = parsed
        .is_none()
        .then(|| format!("Enter a whole number from 0 to {}.", format_number(limit)));
    let submit = move |_| {
        let Some(count) = parsed else { return };
        let input = scale_input(
            network,
            &group,
            count,
            hours.peek().parse::<u64>().unwrap_or(1),
            Timestamp::now(),
        );
        on_review.call(Proposal {
            title: format!("Scale {} to {count}", group.name),
            operation: "group.scale",
            input,
            scope: scope.clone(),
            destructive: false,
        });
    };
    rsx! {
        Modal { id: "group-scale", title: "Scale {row.group.name}", kind: ModalKind::Form, on_dismiss,
            actions: rsx! {
                Button { label: "Review plan", variant: ButtonVariant::Primary, disabled: parsed.is_none(), on_press: submit }
            },
            div { class: "ui-stack",
                p { "Currently {format_number(row.running())} running of {format_number(row.desired)} desired. Nothing changes until you review and confirm the plan." }
                NumberField { id: "group-scale-replicas", label: "Desired replicas", value: replicas(), max: limit as i32,
                    error, on_edit: move |value| replicas.set(value) }
                if buffer {
                    Select { id: "group-scale-expiry", label: "Override for", value: hours(),
                        hint: "Ready-buffer groups return to their policy when the override expires.",
                        options: vec![Choice::new("1", "1 hour"), Choice::new("4", "4 hours"), Choice::new("24", "24 hours")],
                        on_select: move |value| hours.set(value) }
                }
            }
        }
    }
}
