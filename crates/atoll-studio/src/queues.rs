//! Waiting players. Queue and reservation counts overlap, so never add them.
//! Inspection deliberately omits player identities. Never infer a place
//! in line from the authorized waiting-area directory.

mod lobby;
mod settings;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, OperationDescriptor, Timestamp,
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Glyph, format_number, format_quantity,
    page::{Ago, Details, PageHead, Trouble},
};
use dioxus::prelude::*;
use serde::{Deserialize, Deserializer, de::IgnoredAny};
use serde_json::json;

use crate::{
    Route,
    actions::{Action, use_actions},
    instances::{GroupsScreen, ServerLink, read},
    live, words,
    workspace::Session,
};

pub(crate) use lobby::LobbyHelp;
use settings::Settings;
pub(crate) use settings::{GameWaiting, summary};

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
    if session.network.is_none() {
        return rsx! {
            PageHead { title: "Servers" }
            p { "Select a network to see who is waiting." }
            Button { label: "Choose network", on_press: session.switch_network }
        };
    };
    if !available(&session.catalog.read()) {
        return rsx! {
            PageHead { title: "Servers" }
            p { "Ask an administrator for permission to see who is waiting on this network." }
        };
    }
    rsx! { GroupsScreen {} }
}

/// The rare things of the Servers page.
#[component]
pub(super) fn RulesMenu(rules: Signal<bool>) -> Element {
    let session = use_context::<Session>();
    let allowed = use_memo(move || has_rules(&session.catalog.read()));
    rsx! {
        if allowed() {
            atoll_ui::DropdownMenu { id:"servers-more", label:"⋯", subject:"Servers",
                items: vec![atoll_ui::MenuItem::new("rules", "Rules for waiting")],
                on_select: move |_: String| rules.set(true) }
        }
    }
}

/// The waiting rules open from the page's menu, whether or not anybody waits.
pub(super) fn has_rules(catalog: &[OperationDescriptor]) -> bool {
    available(catalog) && catalog.iter().any(|op| op.name == "queue.settings.get")
}

/// The one game every waiting player is in line for. With several games
/// nobody can tell from outside who waits for which.
pub(crate) async fn sole_game(
    client: &Client,
    network: NetworkId,
    visitors: usize,
) -> Result<Option<GroupId>, ApiError> {
    let queues = read::<Queues>(client, "queue.inspect", &json!({"network_id":network})).await?;
    Ok(queues.sole_game(visitors))
}

#[component]
pub(super) fn WaitingPlayers(
    network: NetworkId,
    names: BTreeMap<GroupId, String>,
    rules: Signal<bool>,
) -> Element {
    let session = use_context::<Session>();
    let catalog = session.catalog.read();
    let has = |name: &str, write| {
        catalog
            .iter()
            .any(|op| op.name == name && op.supports_plan == write)
    };
    let settings = has("queue.settings.get", false);
    let edit = has("queue.settings.set", true);
    let directory = has("player.directory", false) && has("player.sessions", false);
    // Drop old data, drafts and pending reviews when scope or access changes.
    rsx! { Monitor { key: "{network}/{settings}/{edit}/{directory}", network, names, settings, edit, directory, rules } }
}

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

#[derive(Clone, PartialEq, Deserialize)]
struct Ticket {
    room: Option<GroupId>,
    rank: Option<u32>,
    age_seconds: u64,
    detached: bool,
    connecting: bool,
    ready: bool,
    deferred: Option<Reason>,
}

// Keep only known, public descriptions. Unknown server text must not be
// retained in a snapshot or shown as an explanation.
#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Party,
    Team,
    Rating,
    Latency,
    Population,
    Budget,
    Capacity,
    Preparation,
    Invalid,
    #[serde(other)]
    Other,
}

#[derive(Clone, PartialEq, Default, Deserialize)]
struct Room {
    deadline: Option<Timestamp>,
    #[serde(deserialize_with = "roster_size")]
    locked: usize,
    #[serde(skip)]
    players: Vec<Ticket>,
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

struct Snapshot {
    updated: Timestamp,
    queued: u32,
    connecting: u32,
    retained: u32,
    oldest_seconds: u64,
    seats: Seats,
    rooms: BTreeMap<Option<GroupId>, Room>,
    busy: BTreeSet<GroupId>,
    matches: Vec<Allocation>,
    names: BTreeMap<GroupId, String>,
    settings: Option<Settings>,
}

impl Reason {
    fn description(self) -> &'static str {
        match self {
            Self::Party => "The rest of the party isn’t ready.",
            Self::Team => "The party or team choice doesn’t fit this round.",
            Self::Rating => "Atoll is looking for players with similar ratings.",
            Self::Latency => "The connection is too slow or hasn’t been measured yet.",
            Self::Population => "The game needs more players who can play together.",
            Self::Budget => "Atoll is still looking for a round that fits.",
            Self::Capacity => "No server has room for another round.",
            Self::Preparation => "The server couldn’t get the round ready in time.",
            Self::Invalid => "The request to join this game wasn’t valid.",
            Self::Other => "Atoll hasn’t given a reason for the wait.",
        }
    }
}

fn phase(value: &str) -> &'static str {
    match value {
        "transferring" => "Moving players",
        "closing" => "Ending",
        _ => words::phase(value).0,
    }
}

fn elapsed(seconds: u64) -> String {
    let (value, unit) = match seconds {
        0 => return "less than a second".into(),
        1..60 => (seconds, "second"),
        60..3600 => (seconds / 60, "minute"),
        _ => (seconds / 3600, "hour"),
    };
    let suffix = if value == 1 { "" } else { "s" };
    format!("{} {unit}{suffix}", format_number(value))
}

impl Room {
    /// What the whole group in line still needs, in one phrase.
    fn next(&self, minimum: Option<u32>, suspended: bool, sampled: Timestamp) -> String {
        if suspended {
            return "New arrivals are paused".into();
        }
        if self.locked > 0 {
            return "The next round is being prepared".into();
        }
        if let Some(at) = self.deadline {
            let left = at.duration_since(sampled).unwrap_or_default().as_secs();
            return format!("Starts in {}", elapsed(left));
        }
        if let Some(minimum) = minimum.map(|n| n as usize) {
            match minimum.saturating_sub(self.players.len()) {
                0 => {}
                1 => return "One more player needed".into(),
                needed => return format!("{} more players needed", format_number(needed)),
            }
        }
        if let Some((reason, _)) = self.reasons.iter().max_by_key(|(_, count)| **count) {
            return reason.trim_end_matches('.').into();
        }
        if self.ready < self.players.len() {
            return "The players’ games haven’t answered yet".into();
        }
        "Waiting for the next round".into()
    }

    fn reason(&self, ticket: &Ticket, minimum: Option<u32>, suspended: bool) -> String {
        if suspended {
            return "The network has paused new arrivals.".into();
        }
        if !ticket.ready {
            return "The player’s game hasn’t answered yet.".into();
        }
        if let Some(reason) = ticket.deferred {
            return reason.description().into();
        }
        if ticket.room.is_none() {
            return "Waiting for a place on the network.".into();
        }
        if self.locked > 0 {
            return "The next round is being prepared.".into();
        }
        if self.deadline.is_some() {
            return "The countdown has started.".into();
        }
        if let Some(needed) = minimum.map(|n| (n as usize).saturating_sub(self.ready))
            && needed > 0
        {
            return format!(
                "Waiting for {}.",
                format_quantity(needed, "more player", "more players")
            );
        }
        "Waiting for the next round.".into()
    }
}

impl Queues {
    fn sole_game(&self, visitors: usize) -> Option<GroupId> {
        let waiting = || self.tickets.iter().filter(|ticket| !ticket.detached);
        let game = waiting().next()?.room?;
        // More people than places means that somebody is only passing through.
        (waiting().all(|ticket| ticket.room == Some(game)) && visitors <= waiting().count())
            .then_some(game)
    }

    fn snapshot(
        self,
        seats: Seats,
        names: BTreeMap<GroupId, String>,
        settings: Option<Settings>,
    ) -> Snapshot {
        let mut rooms: BTreeMap<_, _> = self
            .rooms
            .into_iter()
            .map(|(id, room)| (Some(id), room))
            .collect();
        // A held place still protects the game's settings. Running rounds
        // already have their players and can finish under their old rules.
        let mut busy = self
            .matches
            .iter()
            .filter(|game| !matches!(game.phase.as_str(), "running" | "closing"))
            .map(|game| game.group)
            .collect::<BTreeSet<_>>();
        for ticket in self.tickets {
            if let Some(group) = ticket.room {
                busy.insert(group);
            }
            if ticket.detached || ticket.connecting {
                continue;
            }
            let room = rooms.entry(ticket.room).or_default();
            room.ready += usize::from(ticket.ready);
            room.oldest = room.oldest.max(ticket.age_seconds);
            if let Some(reason) = ticket.deferred {
                *room.reasons.entry(reason.description()).or_default() += 1;
            }
            room.players.push(ticket);
        }
        rooms.retain(|_, room| {
            !room.players.is_empty() || room.locked > 0 || room.deadline.is_some()
        });
        for room in rooms.values_mut() {
            room.players
                .sort_by_key(|ticket| ticket.rank.unwrap_or(u32::MAX));
        }
        Snapshot {
            updated: Timestamp::now(),
            queued: self.queued,
            connecting: self.connecting,
            retained: self.retained,
            oldest_seconds: self.oldest_seconds,
            seats,
            rooms,
            busy,
            matches: self.matches,
            names,
            settings,
        }
    }
}

async fn inspect(
    client: &Client,
    network: NetworkId,
    names: BTreeMap<GroupId, String>,
    settings: bool,
) -> Result<Snapshot, ApiError> {
    let input = json!({"network_id":network});
    let queues = read::<Queues>(client, "queue.inspect", &input).await?;
    let seats = read::<Seats>(client, "reservation.inspect", &input).await?;
    let settings = if settings {
        Some(read::<Settings>(client, "queue.settings.get", &input).await?)
    } else {
        None
    };
    Ok(queues.snapshot(seats, names, settings))
}

#[component]
fn Monitor(
    network: NetworkId,
    names: ReadSignal<BTreeMap<GroupId, String>>,
    settings: bool,
    edit: bool,
    directory: bool,
    rules: Signal<bool>,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let query = move || {
        session.query(
            "queue.inspect",
            json!({"network_id":network,"names":&*names.peek(),"settings":settings}),
        )
    };
    let mut feed = use_signal(|| query().last::<std::rc::Rc<Snapshot>>());
    let mut verified = use_signal(|| false);
    let mut open = rules;
    let mut polling = use_future(move || async move {
        loop {
            live::wait_until_visible().await;
            let current = names.peek().clone();
            let result = query()
                .run(async move {
                    inspect(&client(), network, current, settings)
                        .await
                        .map(std::rc::Rc::new)
                })
                .await;
            if result.is_ok() && !*verified.peek() {
                verified.set(true);
            }
            let denied = result.as_ref().err().map(|error| error.code);
            feed.write().update(result);
            if matches!(denied, Some(ErrorCode::Unauthorized | ErrorCode::Forbidden)) {
                open.set(false);
                return;
            }
            let busy = feed.peek().value.as_ref().is_some_and(|s| s.queued > 0);
            live::wait(if busy { 5_000 } else { 15_000 }).await;
        }
    });
    let view = feed.read();
    let show = use_callback(move |()| open.set(true));
    let can_open = settings && view.value.is_some() && view.error.is_none();
    use_actions(if can_open {
        vec![Action::callback(
            "Rules for waiting",
            "queue settings players places countdown",
            Glyph::Settings,
            show,
        )]
    } else {
        Vec::new()
    });
    // Somebody who asked for this list gets an answer when it is empty.
    let asked = matches!(use_route::<Route>(), Route::Queues { .. });
    let lines = view
        .value
        .as_ref()
        .map(|snapshot| snapshot.lines(network))
        .unwrap_or_default();
    let paused = view.value.as_ref().is_some_and(|s| s.seats.suspended);
    if lines.is_empty() && !asked && !paused && !open() && view.error.is_none() {
        return rsx! {
            if let Some(snapshot) = &view.value { {snapshot.render(network)} }
        };
    }
    rsx! {
        section { class: "ui-stack servers-waiting", aria_label:"Waiting players",id:"waiting-players",
            onmounted:move |_| {
                #[cfg(target_arch="wasm32")]
                if asked && let Some(section) = web_sys::window().and_then(|w|w.document()).and_then(|d|d.get_element_by_id("waiting-players")) {
                    section.scroll_into_view();
                }
            },
            if let Some(at)=view.stale_since() {
                live::RefreshNotice {last_success:at,on_retry:move |_|polling.restart()}
            } else if let Some(error)=&view.error {
                Trouble {title:"Couldn’t load waiting players",body:crate::instances::failure(error),on_retry:move |_|polling.restart()}
            }
            if let Some(snapshot) = &view.value {
                div { class: "servers-work",
                    div { class: "ui-stack",
                        if !lines.is_empty() {
                            h2 { "Waiting players" }
                            WaitingGames { lines, directory }
                            Details { label: "Show details", remember: "queues.places",
                                {snapshot.places(network)}
                            }
                        } else if asked { p { class:"servers-note", "Nobody is waiting." } }
                        {snapshot.render(network)}
                    }
                    if open() && verified() && let Some(data) = &snapshot.settings {
                        settings::Panel { network, settings: data.clone(), names: snapshot.names.clone(), busy: snapshot.busy.clone(), edit,
                            stale: view.error.is_some(), on_close: move |_| open.set(false),
                            on_applied: move |_| {
                                open.set(false);
                                polling.restart();
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One game and everybody in line for it.
#[derive(Clone, PartialEq)]
struct Line {
    game: String,
    href: Option<String>,
    players: usize,
    longest: String,
    next: String,
}

#[derive(Default, Deserialize)]
struct Directory {
    players: Vec<Visitor>,
    total: u32,
}

#[derive(Deserialize)]
struct Visitor {
    name: String,
}

impl Directory {
    /// "Ada, Milo, Zoe and 4 more".
    fn names(&self) -> String {
        const SHOWN: usize = 8;
        let mut text = self
            .players
            .iter()
            .take(SHOWN)
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let rest = (self.total as usize).max(self.players.len()) - self.players.len().min(SHOWN);
        if rest > 0 {
            text.push_str(&format!(" and {} more", format_number(rest)));
        }
        text
    }
}

fn game_lines(lines: &[Line], directory: Option<&Directory>) -> Element {
    // The waiting area also holds people who are still connecting, and says
    // nothing about their game. Put a name beside a game only if it is certain.
    let certain = directory
        .filter(|d| lines.len() == 1 && d.total > 0 && d.total as usize <= lines[0].players);
    let apart = directory.filter(|d| certain.is_none() && d.total > 0);
    rsx! {
        div { class:"servers-scroll", role:"region", aria_label:"Players in line",tabindex:"0",
            table { class:"servers-table queue-games",aria_label:"Waiting players",
                thead { tr {
                    th { scope:"col","Game" }
                    th { scope:"col","Who" }
                    th { scope:"col","Longest wait" }
                    th { scope:"col","What’s next" }
                } }
                tbody {
                    for line in lines {
                        tr { key:"{line.game}/{line.href:?}",
                            th { scope:"row",
                                if let Some(href) = &line.href {
                                    ServerLink { label:line.game.clone(), href:href.clone() }
                                } else { "{line.game}" }
                            }
                            td {
                                if let Some(list) = certain { {list.names()} }
                                else { {format_quantity(line.players,"player","players")} }
                            }
                            td { "{line.longest}" }
                            td { "{line.next}" }
                        }
                    }
                }
            }
        }
        if let Some(list) = apart {
            p { "In the waiting area: {list.names()}" }
        }
    }
}

#[component]
fn WaitingGames(lines: Vec<Line>, directory: bool) -> Element {
    let (names, mut refresh) =
        crate::instances::polling::use_poll(60_000, move |client| async move {
            if !directory {
                return Ok(Directory::default());
            }
            let input = json!({"world":words::WAITING_AREA,"limit":500});
            read::<Directory>(&client, "player.directory", &input).await
        });
    let names = names.read();
    let refused = names
        .error
        .as_ref()
        .is_some_and(|e| matches!(e.code, ErrorCode::Forbidden | ErrorCode::Unauthorized));
    rsx! {
        {game_lines(&lines, names.value.as_ref())}
        if let Some(at)=names.stale_since() {
            live::RefreshNotice {last_success:at,on_retry:move |_|refresh.restart()}
        } else if names.error.is_some() && !refused {
            Trouble {title:"Couldn’t load player names",body:"The list of games is still correct.",on_retry:move |_|refresh.restart()}
        }
    }
}

// A countdown is often shorter than Ago's one-minute display unit.
#[component]
fn Deadline(at: Timestamp, sampled: Timestamp) -> Element {
    let Some(left) = at
        .duration_since(sampled)
        .filter(|time| time.as_secs() < 60)
    else {
        return rsx! { Ago { at: at.to_string() } };
    };
    let text = format!("in {}", elapsed(left.as_secs()));
    let timestamp = at.to_string();
    #[cfg(target_arch = "wasm32")]
    let full = String::from(js_sys::Date::new(&timestamp.clone().into()).to_string());
    #[cfg(not(target_arch = "wasm32"))]
    let full = timestamp.clone();
    rsx! { time { datetime: timestamp, title: full.clone(), aria_label: "{text}, {full}", "{text}" } }
}

#[component]
fn Places(
    room: Room,
    minimum: Option<u32>,
    suspended: bool,
    label: String,
    href: Option<String>,
) -> Element {
    // Limit mounted rows without dropping anyone from the room's totals.
    let mut visible = use_signal(|| 20_usize);
    rsx! {
        tbody {
            for ticket in room.players.iter().take(visible()) {
                tr {
                    th { scope:"row",
                        if let Some(link) = &href {
                            ServerLink { label:label.clone(), href:link.clone() }
                        } else { "{label}" }
                    }
                    td { {ticket.rank.map_or_else(|| "Waiting for a place".into(), |rank| format!("Place {}", format_number(rank)))} }
                    td { "Waiting for {elapsed(ticket.age_seconds)}" }
                    td { "{room.reason(ticket, minimum, suspended)}" }
                }
            }
            if room.players.len() > visible() {
                tr { td { colspan:"4", Button { label:"Show more players",on_press:move |_| visible +=20 } } }
            }
        }
    }
}

impl Snapshot {
    fn game(&self, group: GroupId) -> String {
        self.names
            .get(&group)
            .cloned()
            .or_else(|| self.settings.as_ref()?.room(group).map(|r| r.host.clone()))
            .unwrap_or_else(|| "Game".into())
    }

    fn minimum(&self, group: Option<GroupId>) -> Option<u32> {
        let settings = self.settings.as_ref()?;
        Some(settings.room(group?)?.minimum)
    }

    fn lines(&self, network: NetworkId) -> Vec<Line> {
        self.rooms
            .iter()
            .filter(|(_, room)| !room.players.is_empty())
            .map(|(group, room)| Line {
                game: group.map_or_else(|| "Joining the network".into(), |id| self.game(id)),
                href: group.map(|id| Route::group(Some(network), id).to_string()),
                players: room.players.len(),
                longest: elapsed(room.oldest),
                next: room.next(self.minimum(*group), self.seats.suspended, self.updated),
            })
            .collect()
    }

    fn places(&self, network: NetworkId) -> Element {
        rsx! {
            div { class:"servers-scroll", role:"region", aria_label:"Places in line",tabindex:"0",
                table { class:"servers-table queue-places",aria_label:"Places in line",
                    thead { tr {
                        th { scope:"col","Game" }
                        th { scope:"col","Place" }
                        th { scope:"col","Wait" }
                        th { scope:"col","Reason" }
                    } }
                    for (group,room) in &self.rooms {
                        if !room.players.is_empty() {
                            Places { key:"{group:?}", room:room.clone(),suspended:self.seats.suspended,
                                label:group.map_or_else(||"Joining the network".into(), |id|self.game(id)),
                                href:group.map(|id|Route::group(Some(network),id).to_string()),
                                minimum:self.minimum(*group) }
                        }
                    }
                }
            }
        }
    }

    fn render(&self, network: NetworkId) -> Element {
        let seats = &self.seats;
        let details = self.queued > 0
            || self.connecting > 0
            || self.retained > 0
            || seats.occupied > 0
            || seats.held > 0
            || !self.matches.is_empty()
            || !self.rooms.is_empty();
        rsx! {
            if seats.suspended {
                Alert { title: "New arrivals are paused", tone: AlertTone::Warning,
                    body: "Players can’t take a new place on the network yet." }
            }
            if details {
                Details { label: "Technical details", remember: "queues.technical",
                    if self.queued > 0 {
                        p { "{format_number(self.queued)} waiting across the network. The longest wait is {elapsed(self.oldest_seconds)}." }
                    }
                    if self.connecting > 0 {
                        p { "{format_number(self.connecting)} connecting to a reserved place." }
                    }
                    if self.retained > 0 {
                        p { {format_quantity(self.retained as usize, "place", "places")} " in line kept for lost connections." }
                    }
                    p {
                        {format_quantity(seats.occupied as usize, "seat in use", "seats in use")}
                        " · {format_number(seats.held)} reserved, including {format_number(seats.grants)} for lost connections"
                    }
                    for (group, room) in &self.rooms {
                        p {
                            strong { {group.map_or_else(|| "Joining the network".into(), |id| self.game(id))} }
                            if !room.players.is_empty() { " · longest wait of {elapsed(room.oldest)}" }
                            if room.locked > 0 { " · {format_number(room.locked)} in the round" }
                            if let Some(at) = room.deadline {
                                if room.locked > 0 { " · held places expire " } else { " · countdown ends " }
                                Deadline { at, sampled: self.updated }
                            }
                        }
                        for (reason, count) in &room.reasons {
                            p { "{format_number(count)} · {reason}" }
                        }
                    }
                    for game in &self.matches {
                        div { class: "ui-row",
                            Button { label: self.game(game.group), variant: ButtonVariant::Link, shell_link: true,
                                href: Route::instance(Some(network), game.group, game.instance, None, None, None).to_string() }
                            span {
                                "{phase(&game.phase)} · " {format_quantity(game.players as usize, "player", "players")} " · copy generation {game.generation}"
                                if let Some(slot) = game.slot { " · arena slot {slot}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
