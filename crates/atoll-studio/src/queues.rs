//! Network-scoped queue and match snapshots. Keep the two admission reads
//! together on screen, but never add their overlapping populations.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, OperationDescriptor, Timestamp,
};
use atoll_ui::{
    Alert, AlertTone, Button, Card, DataTable, EmptyKind, EmptyState, ReadState, Spinner, StatTile,
    TableCell, TableColumn, TableRow, format_number,
};
use dioxus::prelude::*;
use serde::{Deserialize, Deserializer, de::IgnoredAny};
use serde_json::json;

use crate::{
    Route, control,
    instances::{read, short},
    live,
    overview::{duration, reading},
    workspace::Session,
};

#[cfg(test)]
mod tests;

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    ["queue.inspect", "reservation.inspect"].iter().all(|name| {
        catalog
            .iter()
            .any(|op| op.name == *name && !op.supports_plan)
    })
}

#[component]
pub(super) fn QueuesScreen() -> Element {
    let session = use_context::<Session>();
    let Some(network) = session.network else {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to inspect its queues and matches.",
                action: rsx! { Button { label: "Choose network", on_press: session.switch_network } } }
        };
    };
    let catalog = session.catalog.read();
    if !available(&catalog) {
        return rsx! {
            EmptyState { title: "Queue inspection unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for network read access to queues and reservations." }
        };
    }
    let names = catalog
        .iter()
        .any(|op| op.name == "group.list" && !op.supports_plan);
    // Losing an operation unmounts the poller and its last authorized result.
    rsx! { Monitor { key: "{network}/{names}", network, names } }
}

// Decode only fields used in the operator view. In particular, do not keep
// ticket IDs, roster membership or the per-seat list in component state.
#[derive(Deserialize)]
struct Queues {
    queued: u32,
    connecting: u32,
    retained: u32,
    oldest_seconds: u64,
    tickets: Vec<Ticket>,
    rooms: BTreeMap<GroupId, Room>,
    matches: Vec<Allocation>,
}

#[derive(Deserialize)]
struct Ticket {
    room: Option<GroupId>,
    age_seconds: u64,
    detached: bool,
    connecting: bool,
    ready: bool,
    deferred: Option<String>,
}

#[derive(Default, Deserialize)]
struct Room {
    deadline: Option<Timestamp>,
    #[serde(deserialize_with = "roster_size")]
    locked: usize,
    #[serde(skip)]
    waiting: usize,
    #[serde(skip)]
    ready: usize,
    #[serde(skip)]
    oldest: u64,
    #[serde(skip)]
    reasons: BTreeMap<&'static str, usize>,
}

fn roster_size<'de, D: Deserializer<'de>>(data: D) -> Result<usize, D::Error> {
    Ok(Vec::<IgnoredAny>::deserialize(data)?.len())
}

#[derive(Deserialize)]
struct Allocation {
    id: String,
    group: GroupId,
    instance: InstanceId,
    generation: u64,
    slot: Option<u32>,
    phase: String,
    players: u32,
}

#[derive(Deserialize)]
struct Seats {
    held: u32,
    occupied: u32,
    grants: u32,
    suspended: bool,
}

#[derive(Deserialize)]
struct Group {
    id: GroupId,
    name: String,
}

struct Snapshot {
    updated: String,
    queued: u32,
    connecting: u32,
    retained: u32,
    oldest_seconds: u64,
    seats: Seats,
    rooms: Vec<TableRow>,
    matches: Vec<TableRow>,
}

fn deferral(reason: &str) -> &'static str {
    match reason {
        "party" => "Incomplete party",
        "team" => "Team size",
        "rating" => "Rating window",
        "latency" => "Latency",
        "population" => "More players needed",
        "budget" => "Search limit",
        "capacity" => "No capacity",
        "preparation" => "Server preparation",
        "invalid" => "Invalid request",
        _ => "Other",
    }
}

fn phase(value: &str) -> &'static str {
    match value {
        "preparing" => "Preparing",
        "transferring" => "Transferring",
        "starting" => "Starting",
        "running" => "Running",
        "closing" => "Closing",
        _ => "Unknown",
    }
}

fn number(value: impl Into<u64>) -> TableCell {
    let value = value.into();
    TableCell::Number(value as f64, value.to_string())
}

impl Room {
    fn row(self, network: NetworkId, group: GroupId, label: String) -> TableRow {
        let deadline = self
            .deadline
            .map(|time| time.into_jiff().strftime("%H:%M:%S UTC").to_string());
        let clock = match (self.locked, deadline) {
            (0, None) => "Waiting".into(),
            (0, Some(time)) => format!("Closes at {time}"),
            (size, None) => format!("{} locked", format_number(size)),
            (size, Some(time)) => format!("{} locked until {time}", format_number(size)),
        };
        let reasons = if self.reasons.is_empty() {
            "—".into()
        } else {
            self.reasons
                .into_iter()
                .map(|(label, count)| format!("{label} ({})", format_number(count)))
                .collect::<Vec<_>>()
                .join(" · ")
        };
        TableRow {
            id: group.to_string(),
            label,
            href: Route::group(Some(network), group).to_string(),
            cells: vec![
                number(self.waiting as u64),
                number(self.ready as u64),
                if self.waiting > 0 {
                    TableCell::Number(self.oldest as f64, duration(self.oldest))
                } else {
                    TableCell::Text("—".into())
                },
                TableCell::Text(clock),
                TableCell::Text(reasons),
            ],
            selected: false,
            actions: vec![],
        }
    }
}

impl Queues {
    fn snapshot(
        mut self,
        network: NetworkId,
        seats: Seats,
        names: BTreeMap<GroupId, String>,
    ) -> Snapshot {
        let name = |id: GroupId| {
            names
                .get(&id)
                .cloned()
                .unwrap_or_else(|| short(&id.to_string()))
        };
        // The global line includes unassigned tickets. Only live tickets still
        // waiting for a seat contribute to a mode's wait and deferral totals.
        for ticket in self.tickets {
            let Some(group) = ticket.room else { continue };
            if ticket.detached || ticket.connecting {
                continue;
            }
            let room = self.rooms.entry(group).or_default();
            room.waiting += 1;
            room.ready += usize::from(ticket.ready);
            room.oldest = room.oldest.max(ticket.age_seconds);
            if let Some(reason) = ticket.deferred {
                *room.reasons.entry(deferral(&reason)).or_default() += 1;
            }
        }
        let rooms = self
            .rooms
            .into_iter()
            .map(|(group, room)| room.row(network, group, name(group)))
            .collect();
        let matches = self
            .matches
            .into_iter()
            .map(|m| TableRow {
                id: m.id,
                label: format!("{} · {}", name(m.group), short(&m.instance.to_string())),
                href: Route::instance(Some(network), m.group, m.instance, None, None, None)
                    .to_string(),
                cells: vec![
                    TableCell::Text(phase(&m.phase).into()),
                    number(m.players),
                    number(m.generation),
                    m.slot.map_or_else(|| TableCell::Text("—".into()), number),
                ],
                selected: false,
                actions: vec![],
            })
            .collect();
        Snapshot {
            updated: live::now(),
            queued: self.queued,
            connecting: self.connecting,
            retained: self.retained,
            oldest_seconds: self.oldest_seconds,
            seats,
            rooms,
            matches,
        }
    }
}

async fn inspect(client: &Client, network: NetworkId, names: bool) -> Result<Snapshot, ApiError> {
    let input = json!({"network_id":network});
    let queues = read::<Queues>(client, "queue.inspect", &input).await?;
    let seats = read::<Seats>(client, "reservation.inspect", &input).await?;
    let names = if names
        && (!queues.rooms.is_empty()
            || !queues.matches.is_empty()
            || queues.tickets.iter().any(|t| t.room.is_some()))
    {
        control::list::<Group>(client, "group.list", input)
            .await?
            .into_iter()
            .map(|g| (g.id, g.name))
            .collect()
    } else {
        BTreeMap::new()
    };
    Ok(queues.snapshot(network, seats, names))
}

#[derive(Default)]
struct Feed {
    snapshot: Option<Snapshot>,
    failure: Option<&'static str>,
}

impl Feed {
    fn fail(&mut self, code: ErrorCode) {
        if matches!(
            code,
            ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound
        ) {
            self.snapshot = None;
        }
        self.failure = Some(match code {
            ErrorCode::Unauthorized | ErrorCode::Forbidden => "Network read access is required.",
            ErrorCode::NotFound => "The network is unavailable. Check your selection.",
            ErrorCode::RateLimited => "Too many requests. Wait a moment before resuming.",
            _ => "Cannot refresh queue data. Check your connection and resume updates.",
        });
    }
}

#[component]
fn Monitor(network: NetworkId, names: bool) -> Element {
    let Session {
        client, expired, ..
    } = use_context::<Session>();
    let mut feed = use_signal(Feed::default);
    let mut paused = use_signal(|| false);
    let mut resuming = use_signal(|| false);
    let mut polling = use_future(move || async move {
        loop {
            let result = inspect(&client(), network, names).await;
            resuming.set(false);
            match result {
                Ok(snapshot) => feed.set(Feed {
                    snapshot: Some(snapshot),
                    failure: None,
                }),
                Err(error) => {
                    feed.write().fail(error.code);
                    paused.set(true);
                    if error.code == ErrorCode::Unauthorized {
                        expired.call(());
                    }
                    return;
                }
            }
            live::wait(5_000).await;
        }
    });
    let view = feed.read();
    rsx! {
        div { class:"ui-stack",
            div {class:"ui-row",
                Button { label:if paused() {"Resume updates"} else {"Pause updates"},
                    on_press:move |_| {
                        paused.toggle();
                        if paused() {
                            polling.cancel();
                        } else {
                            resuming.set(true);
                            polling.restart();
                        }
                    }
                }
                span {class:"ui-caption",role:"status",
                    if paused() { "Updates paused" } else if resuming() { "Refreshing…" } else { "Updates every 5 seconds" }
                }
                if let Some(snapshot) = &view.snapshot {
                    span { class:"ui-caption", "Last updated {snapshot.updated}" }
                }
            }
            if !resuming() && let Some(message) = view.failure {
                Alert { title:"Queue updates interrupted", tone:AlertTone::Warning, body:message }
            }
            if let Some(snapshot) = &view.snapshot {
                {snapshot.render(paused() || resuming() || view.failure.is_some())}
            } else if !paused() && view.failure.is_none() {
                Spinner { label:"Reading queue and match data…" }
            }
        }
    }
}

fn column(label: &str, numeric: bool, secondary: bool) -> TableColumn {
    TableColumn {
        label: label.into(),
        numeric,
        secondary,
    }
}

impl Snapshot {
    fn render(&self, stale: bool) -> Element {
        let queue = if self.queued > 0 {
            duration(self.oldest_seconds)
        } else {
            "—".into()
        };
        let state = |rows: &[TableRow]| {
            if rows.is_empty() {
                ReadState::Empty
            } else if stale {
                ReadState::Stale {
                    data: rows.to_vec(),
                    last_updated: self.updated.clone(),
                }
            } else {
                ReadState::Ready(rows.to_vec())
            }
        };
        let seats = &self.seats;
        rsx! {
            Card { title:"Network admission", last_updated:stale.then(||self.updated.clone()),
                div { class:"ui-stack",
                    if seats.suspended {
                        Alert { title:"Admission suspended", tone:AlertTone::Warning,
                            body:"The network has paused new seat reservations." }
                    }
                    div { class:"studio-metrics",
                        StatTile {label:"Waiting", reading:reading(format_number(self.queued), "Across all queues")}
                        StatTile {label:"Oldest wait", reading:reading(queue, "Among waiting players")}
                        StatTile {label:"Connecting", reading:reading(format_number(self.connecting), "Moving to a reserved seat")}
                        StatTile {label:"Reconnect grace", reading:reading(format_number(self.retained), "Positions held for reconnect")}
                    }
                    p {class:"ui-caption",
                        "Seats · {format_number(seats.occupied)} occupied · {format_number(seats.held)} held, including {format_number(seats.grants)} protected for reconnect"
                    }
                }
            }
            DataTable { id:"queue-rooms", title:"Waiting rooms", primary:"Server group", shell_links:true,
                columns:vec![column("Waiting",true,false),column("Ready",true,true),column("Oldest wait",true,true),
                    column("Roster",false,false),column("Last deferrals",false,true)],
                rows:state(&self.rooms), on_intent: |_| {},
                empty:rsx!{ EmptyState {kind:EmptyKind::FirstUse,compact:true,title:"No active waiting rooms",
                    guidance:"Mode queues appear as players enter a waiting room."} }
            }
            DataTable { id:"queue-matches", title:"Matches", primary:"Group · instance", shell_links:true,
                columns:vec![column("Phase",false,false),column("Players",true,false),column("Generation",true,true),column("Arena slot",true,true)],
                rows:state(&self.matches), on_intent: |_| {},
                empty:rsx!{ EmptyState {kind:EmptyKind::FirstUse,compact:true,title:"No allocated matches",
                    guidance:"Matches appear when the allocator reserves a server or arena slot."} }
            }
        }
    }
}
