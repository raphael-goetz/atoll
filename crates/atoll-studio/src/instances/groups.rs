//! Server directory. Machine readings, servers and waiting places refresh
//! independently, sharing the same scoped names and assignments.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, Glyph, Modal, ModalKind, NumberField,
    ReadState, Scope, Select, ShellNavigation, format_number,
    page::{PageHead, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    GroupInfo, Proposal, Replica,
    create::AddServers,
    failure,
    summary::{GroupRow, Square, Titles, ordinary, ticks},
};
use crate::{
    Route,
    actions::{Action, use_actions},
    control::{self, Policy},
    live, machines, queues,
    workspace::Session,
};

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
pub(crate) fn ServerLink(label: String, href: String) -> Element {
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
async fn load_rows(
    client: &Client,
    network: NetworkId,
    games: bool,
    titles: &mut Titles,
) -> Result<Vec<GroupRow>, ApiError> {
    let input = json!({"network_id": network});
    let groups = control::list::<GroupInfo>(client, "group.list", input.clone()).await?;
    let names = titles
        .get(
            client,
            groups.iter().filter(|_| games).map(|g| g.name.as_str()),
        )
        .await?;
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
            GroupRow::new(group, own, now).named(names)
        })
        .collect();
    rows.sort_by(|a, b| a.group.name.cmp(&b.group.name));
    Ok(rows)
}

#[component]
pub(crate) fn GroupsScreen() -> Element {
    let session = use_context::<Session>();
    let games = use_memo(move || allowed(&session, "game.get"))();
    let Some(network) = session.network else {
        return rsx! { ChooseNetwork {} };
    };
    if !allowed(&session, "group.list") || !allowed(&session, "instance.list") {
        if queues::available(&session.catalog.read()) {
            return rsx! { OnlyWaiting { network } };
        }
        return rsx! { MissingAccess {} };
    }
    rsx! { Directory { key: "{network}-{games}", network, games } }
}

/// The address of the only machine: the servers with its panel open.
#[component]
pub(crate) fn ServersBeside(network: NetworkId) -> Element {
    let session = use_context::<Session>();
    let games = use_memo(move || allowed(&session, "game.get"))();
    rsx! { Directory { key: "{network}-{games}", network, games, address: true } }
}

#[component]
fn OnlyWaiting(network: NetworkId) -> Element {
    let rules = use_signal(|| false);
    rsx! {
        PageHead { title:"Servers", actions: rsx! { queues::RulesMenu { rules } } }
        queues::WaitingPlayers { network, names:std::collections::BTreeMap::new(), rules }
    }
}

#[component]
fn Directory(network: NetworkId, games: bool, #[props(default)] address: bool) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let expired = session.expired;
    let mut rows = use_signal(live::Kept::default);
    let mut refresh = use_future(move || async move {
        let mut titles = Titles::default();
        loop {
            live::wait_until_visible().await;
            let result = load_rows(&client(), network, games, &mut titles).await;
            let unauthorized = matches!(&result, Err(e) if e.code==ErrorCode::Unauthorized);
            rows.write().update(result);
            if unauthorized {
                expired.call(());
                return;
            }
            live::interval().await;
        }
    });
    let mut rules = use_signal(|| false);
    let mut computer = use_signal(|| address);
    let navigator = use_navigator();
    let mut adding = use_signal(|| false);
    let mut restart = use_signal(|| None::<GroupId>);
    let create = allowed(&session, "group.create")
        && allowed(&session, "template.list")
        && allowed(&session, "environment.list");
    let estimate = ["node.list", "network.list"]
        .iter()
        .all(|op| allowed(&session, op));
    let snapshot = rows.read();
    let data = snapshot.value.as_deref();
    let state = directory_state(&snapshot);
    let open = use_callback(move |()| adding.set(true));
    let can_restart = [
        "group.get",
        "template.list",
        "template.publish",
        "group.rollout.begin",
    ]
    .iter()
    .all(|op| allowed(&session, op));
    let restarting = data.filter(|_| can_restart).and_then(|rows| {
        rows.iter()
            .find(|row| Some(row.group.id) == restart() && restartable(row))
    });
    let fresh = data.is_some() && snapshot.error.is_none();
    let idle = fresh && !adding() && restart().is_none();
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
                        icon: Glyph::Plus, disabled: !fresh, on_press: move |_| adding.set(true) }
                }
                queues::RulesMenu { rules }
            }
        }
        if can_restart && idle && let Some(data) = data {
            for row in data.iter().filter(|row| restartable(row)) {
                RestartAction { key: "{row.group.id}", id:row.group.id, name:row.group.name.clone(),
                    on_open:move |id| restart.set(Some(id)) }
            }
        }
        if let Some(at) = snapshot.stale_since() {
            live::RefreshNotice {last_success:at,on_retry:move |_|refresh.restart()}
        }
        div { class: "servers-work",
            div { class: "servers-main servers-list",
                if estimate && let Some(data) = data {
                    machines::Room { network, on_machine: move |()| { rules.set(false); computer.set(true); },
                        reservations: data.iter().flat_map(|row| row.replicas.iter().filter_map(|copy| machines::Reservation::new(copy, row.group.template_id))).collect::<Vec<_>>(),
                        upgrading: data.iter().any(|row| row.group.rollout.as_ref().is_some_and(|r| r.strategy == "in_place" && r.pending())) }
                }
                GroupsPanel { network, rows: state.clone(), on_retry: move |_| refresh.restart() }
                if !matches!(state, ReadState::Loading) && queues::available(&session.catalog.read()) {
                    queues::WaitingPlayers { network, rules,
                        names:data.unwrap_or_default().iter().map(|row|(row.group.id,row.group.name.clone())).collect::<std::collections::BTreeMap<_,_>>() }
                }
            }
            // One panel at a time. The rules for waiting open from the menu.
            if estimate && computer() && !rules() {
                machines::ComputerPanel { network, on_close: move |()| {
                    computer.set(false);
                    if address { navigator.replace(Route::groups(Some(network))); }
                } }
            }
        }
        if adding() && create && !matches!(state, ReadState::Failed { .. }) {
            AddServers { network, fresh, names: data.unwrap_or_default().iter().map(|row| row.key.clone()).collect::<Vec<_>>(),
                on_cancel: move |_| adding.set(false), on_created: move |_| { adding.set(false); refresh.restart(); } }
        }
        if restart().is_some() {
            if let Some(row) = restarting {
                super::versions::VersionDialog { network,row:row.clone(),restart:true,
                    connected:fresh && session.connected(),on_cancel:move |_|restart.set(None),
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
// choosing Restart opens the same review as the server page.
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
    let saved = atoll_ui::preferences::read("sort", "servers")
        .filter(|n| *n < 10)
        .unwrap_or_default();
    (saved / 2, saved % 2 == 1)
}

fn sort_by(mut sorting: Signal<(usize, bool)>, index: usize) {
    let (column, reverse) = sorting();
    let choice = (index, column == index && !reverse);
    sorting.set(choice);
    atoll_ui::preferences::write("sort", "servers", index * 2 + usize::from(choice.1));
}

// A confirmed empty list is still a usable answer while offline.
pub(super) fn directory_state(rows: &live::Kept<Vec<GroupRow>>) -> ReadState<Vec<GroupRow>> {
    match (&rows.value, &rows.error) {
        (Some(data), _) if data.is_empty() => ReadState::Empty,
        (Some(data), _) => ReadState::Ready(data.clone()),
        (_, Some(error)) => ReadState::Failed {
            message: failure(error),
        },
        _ => ReadState::Loading,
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
    let show_speed = data
        .iter()
        .any(|row| row.speed().is_some_and(|rate| rate <= 19_000));
    let show_count = data.iter().any(|row| row.running() != 1);
    // Ordinary states are the square beside the name. A column of words
    // stands only while one of the servers has something to say.
    let show_state = data.iter().any(|row| !ordinary(row.state().0));
    let visible = |column| match column {
        1 => show_state,
        3 => show_speed,
        4 => show_count,
        _ => true,
    };
    let (column, reverse) = if visible(sorting().0) {
        sorting()
    } else {
        (0, false)
    };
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
        for row in data { {release_warning(&row.group)} }
        div { class: "servers-scroll", role: "region", aria_label: "Servers", tabindex: "0",
            table { class: "servers-table servers-directory", aria_label: "Servers",
                thead { tr {
                    for (index, label) in ["Name", "State", "Players", "Speed", "Running"].into_iter().enumerate().filter(|(index,_)|visible(*index)) {
                        th { scope: "col", class: if index > 1 { "servers-number" },
                            aria_sort: if column != index { "none" } else if reverse { "descending" } else { "ascending" },
                            button { r#type: "button", onclick: move |_| sort_by(sorting,index), "{label}" }
                        }
                    }
                } }
                tbody {
                    for row in order {
                        {server_row(network, row, show_state, show_speed, show_count)}
                    }
                }
            }
        }
    }
}

fn server_row(
    network: NetworkId,
    row: &GroupRow,
    show_state: bool,
    show_speed: bool,
    show_count: bool,
) -> Element {
    let (mood, text) = row.state();
    let quiet = ordinary(mood);
    let running = row.running();
    let speed = row.speed();
    rsx! {
        tr { key: "{row.group.id}",
            th { scope: "row",
                Square { mood, text, spoken: !quiet }
                ServerLink { label: row.group.name.clone(), href: Route::group(Some(network), row.group.id).to_string() }
                if let Some(kind) = row.tag() { span { class: "servers-kind", " {kind}" } }
            }
            if show_state { td { class: "servers-state", if !quiet { "{text}" } } }
            td { class: "servers-number", "data-label": "Players", "{row.occupancy()}" }
            if show_speed {
                td { class: "servers-number", "data-label": "Speed",
                    if let Some(rate) = speed.filter(|rate| *rate <= 19_000) { "{ticks(rate)} of 20 ticks" }
                }
            }
            if show_count {
                td { class: "servers-number", "data-label": "Running",
                    if running == row.desired { "{running}" } else { "{running} of {row.desired}" }
                }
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
    enabled: bool,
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
                Button { label: "What will happen", variant: ButtonVariant::Primary, disabled: !enabled || parsed.is_none(), on_press: submit }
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
