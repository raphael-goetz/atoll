//! Server directory. Only the list and the room estimate poll on this page.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, Glyph, Modal, ModalKind, NumberField,
    ReadState, Scope, Select, ShellNavigation, format_number,
    page::{PageHead, PageTab, PageTabs, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    GroupInfo, Proposal, Replica,
    create::AddServers,
    failure,
    summary::{GroupRow, kind, speed_label, ticks},
};
use crate::{
    Route,
    actions::{Action, use_actions},
    control::{self, Policy},
    live, machines,
    workspace::Session,
};

#[component]
pub(crate) fn ServerTabs(current: String, network: Option<NetworkId>) -> Element {
    let places = [
        ("/groups", "Servers", Route::groups(network)),
        ("/queues", "Waiting players", Route::queues(network)),
        ("/machines", "Machines", Route::machines(network)),
    ];
    let current = places
        .iter()
        .find(|(path, _, _)| *path == current)
        .map(|p| p.2.to_string())
        .unwrap_or_default();
    let tabs = places
        .into_iter()
        .map(|(_, label, route)| PageTab {
            label: label.to_owned(),
            href: route.to_string(),
            waiting: 0,
        })
        .collect::<Vec<_>>();
    rsx! { PageTabs { label: "Servers", current, tabs } }
}

pub(super) fn allowed(session: &Session, name: &str) -> bool {
    session.catalog.read().iter().any(|op| op.name == name)
}

#[component]
pub(super) fn ChooseNetwork() -> Element {
    let session = use_context::<Session>();
    rsx! {
        PageHead { title: "Servers" }
        p { "Choose a network to see its servers." }
        Button { label: "Choose network", on_press: session.switch_network }
    }
}

#[component]
pub(super) fn MissingAccess() -> Element {
    rsx! {
        PageHead { title: "Servers" }
        p { "Ask an administrator for permission to see servers on this network." }
    }
}

#[component]
pub(super) fn ServerLink(label: String, href: String) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    rsx! {
        a { class: "servers-name", href: href.clone(),
            onclick: move |event| {
                if event.default_action_enabled() && event.modifiers().is_empty()
                    && event.trigger_button() == Some(dioxus_elements::input_data::MouseButton::Primary)
                    && let Some(ShellNavigation(go)) = navigate {
                    event.prevent_default();
                    go.call(href.clone());
                }
            },
            "{label}"
        }
    }
}
async fn load_rows(client: &Client, network: NetworkId) -> Result<Vec<GroupRow>, ApiError> {
    let input = json!({"network_id": network});
    let groups = control::list::<GroupInfo>(client, "group.list", input.clone()).await?;
    let mut replicas = std::collections::BTreeMap::<_, Vec<_>>::new();
    for replica in control::list::<Replica>(client, "instance.list", input).await? {
        replicas
            .entry(replica.base.group_id)
            .or_default()
            .push(replica);
    }
    let now = Timestamp::now();
    let mut rows: Vec<_> = groups
        .into_iter()
        .map(|group| {
            let own = replicas.remove(&group.id).unwrap_or_default();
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

#[component]
pub(crate) fn GroupsScreen() -> Element {
    let session = use_context::<Session>();
    let Some(network) = session.network else {
        return rsx! { ChooseNetwork {} };
    };
    if !allowed(&session, "group.list") || !allowed(&session, "instance.list") {
        return rsx! { MissingAccess {} };
    }
    rsx! { Directory { key: "{network}", network } }
}

#[component]
fn Directory(network: NetworkId) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let expired = session.expired;
    let mut rows = use_signal(|| ReadState::<Vec<GroupRow>>::Loading);
    let mut updated = use_signal(String::new);
    let mut refresh = use_future(move || async move {
        loop {
            match load_rows(&client(), network).await {
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    expired.call(());
                    return;
                }
                Ok(data) => {
                    updated.set(Timestamp::now().to_string());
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
    let mut adding = use_signal(|| false);
    let mut restart = use_signal(|| None::<GroupId>);
    let notices = super::use_notices();
    let create = allowed(&session, "group.create")
        && allowed(&session, "template.list")
        && allowed(&session, "environment.list");
    let estimate = ["node.list", "network.list", "template.list"]
        .iter()
        .all(|op| allowed(&session, op));
    let state = rows();
    let data = match &state {
        ReadState::Ready(data) => Some(data.as_slice()),
        ReadState::Empty => Some(&[][..]),
        _ => None,
    };
    let open = use_callback(move |()| adding.set(true));
    let can_restart = [
        "group.get",
        "template.list",
        "template.publish",
        "group.rollout.begin",
    ]
    .iter()
    .all(|op| allowed(&session, op));
    let restarting = match &state {
        ReadState::Ready(rows) | ReadState::Stale { data: rows, .. } if can_restart => rows
            .iter()
            .find(|row| Some(row.group.id) == restart() && restartable(row)),
        _ => None,
    };
    let idle = data.is_some() && !adding() && restart().is_none();
    use_actions(if create && idle {
        vec![Action::callback(
            "Add servers",
            "New server",
            Glyph::Plus,
            open,
        )]
    } else {
        Vec::new()
    });
    rsx! {
        PageHead { title: "Servers",
            actions: rsx! {
                if create {
                    Button { id: "add-servers", label: "Add servers", variant: ButtonVariant::Game,
                        icon: Glyph::Plus, disabled: data.is_none(), on_press: move |_| adding.set(true) }
                }
            }
        }
        ServerTabs { current: "/groups", network: Some(network) }
        {notices}
        if can_restart && idle && let Some(data) = data {
            for row in data.iter().filter(|row| restartable(row)) {
                RestartAction { key: "{row.group.id}", id:row.group.id, name:row.group.name.clone(),
                    on_open:move |id| restart.set(Some(id)) }
            }
        }
        GroupsPanel { network, rows: state.clone(), on_retry: move |_| refresh.restart() }
        if estimate && let Some(data) = data && !data.is_empty() {
            machines::Room { network,
                reservations: data.iter().flat_map(|row| row.replicas.iter().filter_map(|copy| machines::Reservation::new(copy, row.group.template_id))).collect::<Vec<_>>(),
                upgrading: data.iter().any(|row| row.group.rollout.as_ref().is_some_and(|r| r.strategy == "in_place" && r.pending())) }
        }
        if adding() && create && !matches!(state, ReadState::Failed { .. }) {
            AddServers { network, fresh:data.is_some(), names: data.unwrap_or_default().iter().map(|row| row.group.name.clone()).collect::<Vec<_>>(),
                on_cancel: move |_| adding.set(false), on_created: move |_| { adding.set(false); refresh.restart(); } }
        }
        if restart().is_some() {
            if let Some(row) = restarting {
                super::versions::VersionDialog { network,group:row.group.clone(),restart:true,
                    connected:data.is_some() && session.connected(),on_cancel:move |_|restart.set(None),
                    on_applied:move |_| {restart.set(None);refresh.restart();} }
            } else {
                Modal { id:"restart-unavailable",title:"Restart unavailable", on_dismiss:move |_|restart.set(None),
                    p { "The server or your access changed. Check the list again." } }
            }
        }
    }
}

pub(super) fn restartable(row: &GroupRow) -> bool {
    row.replicas.iter().any(Replica::running)
        && !row
            .group
            .rollout
            .as_ref()
            .is_some_and(|update| update.pending())
}

// The frame owns "Open" search results. Keep only the workflow here so
// choosing Restart opens the same two reviews as the server page.
#[component]
fn RestartAction(id: GroupId, name: String, on_open: EventHandler<GroupId>) -> Element {
    let restart = use_callback(move |()| on_open.call(id));
    use_actions(vec![Action::callback(
        format!("Restart {name}"),
        "Server",
        Glyph::Retry,
        restart,
    )]);
    rsx! {}
}

pub(super) fn release_warning(group: &GroupInfo) -> Element {
    let Some(blocked) = group.content.as_ref().and_then(|c| c.blocked.as_ref()) else {
        return rsx! {};
    };
    let title = if blocked.retrying {
        format!(
            "{} cannot load the new version yet. Atoll will try again.",
            group.name
        )
    } else {
        format!("{} cannot load the new version.", group.name)
    };
    rsx! { Alert { tone: AlertTone::Warning, title, body: blocked.message.clone() } }
}

fn preferred_sort() -> (usize, bool) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten())
        && let Ok(Some(value)) = storage.get_item("atoll.servers.sort")
        && let Ok((index, reverse)) = serde_json::from_str::<(usize, bool)>(&value)
        && index < 5
    {
        return (index, reverse);
    }
    (0, false)
}

fn sort_by(mut sorting: Signal<(usize, bool)>, index: usize) {
    let (column, reverse) = sorting();
    let choice = (index, column == index && !reverse);
    sorting.set(choice);
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten())
        && let Ok(value) = serde_json::to_string(&choice)
    {
        let _ = storage.set_item("atoll.servers.sort", &value);
    }
}

#[component]
pub(crate) fn GroupsPanel(
    network: NetworkId,
    rows: ReadState<Vec<GroupRow>>,
    on_retry: EventHandler<()>,
) -> Element {
    let sorting = use_signal(preferred_sort);
    let data = match &rows {
        ReadState::Ready(data) | ReadState::Stale { data, .. } => data,
        ReadState::Loading => return rsx! { Waiting { what: "Servers" } },
        ReadState::Empty => return rsx! { p { "Add a server to give players a place to join." } },
        ReadState::Failed { message } => {
            return rsx! {
                Trouble { title: "Couldn’t load servers", body: message.clone(), on_retry }
            };
        }
    };
    let mut order = data.iter().collect::<Vec<_>>();
    let (column, reverse) = sorting();
    order.sort_by(|a, b| {
        let cmp = match column {
            1 => a.state().1.cmp(b.state().1),
            2 => a.players().cmp(&b.players()),
            3 => a.speed().cmp(&b.speed()),
            4 => a.running().cmp(&b.running()),
            _ => a.group.name.cmp(&b.group.name),
        };
        if reverse { cmp.reverse() } else { cmp }
    });
    rsx! {
        if matches!(rows, ReadState::Stale { .. }) {
            Trouble { title: "Couldn’t refresh servers", body: "Showing the last counts while Atoll tries again.", on_retry }
        }
        for row in data { {release_warning(&row.group)} }
        div { class: "servers-scroll", role: "region", aria_label: "Servers", tabindex: "0",
            table { class: "servers-table servers-directory", aria_label: "Servers",
                thead { tr {
                    for (index, label) in ["Name", "State", "Players", "Speed", "Running"].into_iter().enumerate() {
                        th { scope: "col",
                            aria_sort: if column != index { "none" } else if reverse { "descending" } else { "ascending" },
                            button { r#type: "button", onclick: move |_| sort_by(sorting,index), "{label}" }
                        }
                    }
                } }
                tbody {
                    for row in order {
                        {server_row(network, row)}
                    }
                }
            }
        }
    }
}

fn server_row(network: NetworkId, row: &GroupRow) -> Element {
    let (mood, text) = row.state();
    let running = row.running();
    let speed = row.speed();
    let title = speed.map(|rate| format!("{} ticks per second", ticks(rate)));
    rsx! {
        tr { key: "{row.group.id}",
            th { scope: "row",
                ServerLink { label: row.group.name.clone(), href: Route::group(Some(network), row.group.id).to_string() }
                span { class: "servers-note", "{kind(&row.group)}" }
            }
            td { StateText { mood, text } }
            td { "data-label": "Players", "{row.occupancy()}" }
            td { "data-label": "Speed", title,
                if let Some(rate) = speed {
                    if rate <= 19_000 { "{ticks(rate)} of 20 ticks" } else { "{speed_label(rate)}" }
                } else if row.sleeping() { "Starts on demand" }
                else if running > 0 { "Waiting for a report" }
            }
            td { "data-label": "Running",
                if running == row.desired { "{running}" } else { "{running} of {row.desired}" }
            }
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
            title: format!("Set {} to {count}", group.name),
            operation: "group.scale",
            input,
            scope: scope.clone(),
            destructive: false,
        });
    };
    rsx! {
        Modal { id: "group-scale", title: "Change how many · {row.group.name}", kind: ModalKind::Form, on_dismiss,
            actions: rsx! {
                Button { label: "What will happen", variant: ButtonVariant::Primary, disabled: parsed.is_none(), on_press: submit }
            },
            div { class: "ui-stack",
                p { "{format_number(row.running())} of {format_number(row.desired)} running. Atoll will show what changes before you confirm." }
                NumberField { id: "group-scale-replicas", label: "How many should run?", value: replicas(), max: limit as i32,
                    error, on_edit: move |value| replicas.set(value) }
                if buffer {
                    Select { id: "group-scale-expiry", label: "Keep this number for", value: hours(),
                        hint: "Atoll returns to the usual rules after this time.",
                        options: vec![Choice::new("1", "1 hour"), Choice::new("4", "4 hours"), Choice::new("24", "24 hours")],
                        on_select: move |value| hours.set(value) }
                }
            }
        }
    }
}
