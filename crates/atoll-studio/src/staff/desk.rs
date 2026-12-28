//! The same navigation, presence data and name lookup on each Players tab.
use std::collections::BTreeMap;

use atoll_types::{GroupId, NetworkId, players::PlayerRef};
use atoll_ui::{
    Button, Choice, EmptyKind, EmptyState, Glyph, Select, TextField, TextKind,
    page::{PageHead, PageTab, PageTabs, SidePanel},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{DIRECTORY, Entry, Listing, STREAM, Workspace, listing, offers};
use crate::{control, live, player, support};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Players,
    Chat,
    Inbox,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Players, Self::Chat, Self::Inbox];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Players => "Players",
            Self::Chat => "Chat",
            Self::Inbox => "Inbox",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Players => "/players",
            Self::Chat => "/chat",
            Self::Inbox => "/support",
        }
    }

    pub(crate) fn href(self, network: NetworkId) -> String {
        format!("{}?network={network}", self.path())
    }

    fn available(self, workspace: Workspace) -> bool {
        let catalog = workspace.catalog.read();
        let has = |op| offers(&catalog, op);
        match self {
            Self::Players => has(DIRECTORY) || has("player.list"),
            Self::Chat => has(STREAM),
            Self::Inbox => support::available(&catalog),
        }
    }
}

#[derive(Clone, PartialEq, Deserialize)]
struct ServerGroup {
    id: GroupId,
    name: String,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Server {
    pub id: atoll_types::InstanceId,
    pub name: String,
}

#[derive(Clone, Copy)]
pub(crate) struct Roster {
    pub network: NetworkId,
    pub tab: Tab,
    pub address: Memo<String>,
    entries_delay: crate::live::reads::Delay,
    servers_delay: crate::live::reads::Delay,
    pub entries: Resource<Result<Listing, atoll_types::ApiError>>,
    pub servers: Resource<Result<Vec<Server>, atoll_types::ApiError>>,
    pub searched: Signal<Option<(atoll_types::players::PlayerRef, String)>>,
    pub query: Signal<String>,
    pub server_filter: Signal<String>,
    pub moved: Signal<u64>,
    pub names: player::Names,
    /// The game the waiting area is in line for, when it is only one.
    waiting_for: Resource<Option<String>>,
}

impl Roster {
    pub(crate) fn entry(self, reference: atoll_types::players::PlayerRef) -> Option<Entry> {
        self.entries
            .read()
            .as_ref()?
            .as_ref()
            .ok()?
            .players
            .iter()
            .find(|p| p.reference == reference)
            .cloned()
    }

    pub(crate) fn name(self, reference: atoll_types::players::PlayerRef) -> Option<String> {
        self.entry(reference)
            .map(|p| p.name)
            .or_else(|| {
                self.searched
                    .read()
                    .as_ref()
                    .filter(|(r, _)| *r == reference)
                    .map(|(_, n)| n.clone())
            })
            .or_else(|| self.names.get(reference))
    }

    pub(crate) fn server(self, id: atoll_types::InstanceId) -> Option<Server> {
        self.servers
            .read()
            .as_ref()?
            .as_ref()
            .ok()?
            .iter()
            .find(|s| s.id == id)
            .cloned()
    }

    pub(crate) fn where_now(self, id: atoll_types::InstanceId) -> String {
        self.server(id)
            .map_or_else(|| "On a server".into(), |s| s.name)
    }

    pub(crate) fn location(self, entry: &Entry) -> String {
        if let Some(server) = self.server(entry.server) {
            return server.name;
        }
        if waits(entry)
            && let Some(Some(game)) = &*self.waiting_for.read()
        {
            return format!("Waiting for {game}");
        }
        crate::words::place(
            entry
                .session
                .as_ref()
                .map_or("", |session| session.destination.world.as_str()),
        )
    }

    pub(crate) fn server_choices(self) -> Vec<Choice> {
        let mut choices = vec![Choice::new("", "All servers")];
        if let Some(Ok(servers)) = &*self.servers.read() {
            choices.extend(
                servers
                    .iter()
                    .map(|server| Choice::new(server.id.to_string(), server.name.clone())),
            );
        }
        if let Some(Ok(listing)) = &*self.entries.read() {
            for player in &listing.players {
                let key = player.server.to_string();
                if choices.iter().any(|choice| choice.id == key) {
                    continue;
                }
                // Staff with directory access can still choose a server by a player there.
                let location = self.location(player);
                let name = if location == "On a server" {
                    format!("Server with {}", player.name)
                } else if waits(player) {
                    location
                } else {
                    format!("{} · {}", location, player.name)
                };
                choices.push(Choice::new(key, name));
            }
        }
        choices
    }

    pub(crate) fn profile(self, reference: atoll_types::players::PlayerRef) -> String {
        format!("{}#player={reference}", self.base())
    }

    pub(crate) fn base(self) -> String {
        if self.permalink().is_some() {
            return Tab::Players.href(self.network);
        }
        (self.address)()
            .split('#')
            .next()
            .unwrap_or_default()
            .to_owned()
    }

    fn permalink(self) -> Option<String> {
        support::parameter(&(self.address)(), "case").filter(|value| value.starts_with("pref_"))
    }

    pub(crate) fn selected(self) -> Option<String> {
        (self.address)()
            .split_once("#player=")
            .map(|(_, player)| player.to_owned())
            .or_else(|| self.permalink())
    }
}

fn waits(entry: &Entry) -> bool {
    entry
        .session
        .as_ref()
        .is_some_and(|session| session.destination.world == crate::words::WAITING_AREA)
}

type GroupNames = BTreeMap<GroupId, String>;

async fn servers(
    workspace: Workspace,
    network: NetworkId,
) -> Result<(Vec<Server>, GroupNames), atoll_types::ApiError> {
    let client = (workspace.client)();
    let input = json!({"network_id":network});
    let groups: Vec<ServerGroup> = control::list(&client, "group.list", input.clone()).await?;
    let instances = control::list(&client, "instance.list", input).await?;
    let games = offers(&workspace.catalog.peek(), "game.get");
    let names = crate::words::ServerNames::load(
        &client,
        groups
            .iter()
            .filter(|_| games)
            .map(|group| group.name.as_str()),
    )
    .await?;
    let titles = groups
        .iter()
        .map(|group| (group.id, names.server(group.id, &group.name).to_owned()))
        .collect();
    Ok((server_names(groups, instances, &names), titles))
}

fn server_names(
    groups: Vec<ServerGroup>,
    instances: Vec<crate::instances::Replica>,
    names: &crate::words::ServerNames,
) -> Vec<Server> {
    let mut running = BTreeMap::<GroupId, Vec<_>>::new();
    for instance in instances {
        if instance.running() && !instance.canary && !instance.retiring {
            running
                .entry(instance.base.group_id)
                .or_default()
                .push(instance.base.id);
        }
    }
    let mut servers = Vec::new();
    for group in groups {
        let Some(instances) = running.remove(&group.id) else {
            continue;
        };
        let label = names.server(group.id, &group.name);
        for id in instances.iter().copied() {
            let name = crate::words::copy_name(label, id, instances.iter().copied());
            servers.push(Server { id, name });
        }
    }
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    servers
}

fn use_roster(tab: Tab, network: NetworkId, workspace: Workspace) -> Roster {
    let client = workspace.client;
    let query = use_signal(String::new);
    let server_filter = use_signal(String::new);
    let moved = use_signal(|| 0u64);
    let searched = use_signal(|| None);
    let directory = super::use_allowed(DIRECTORY);
    let server_access = use_memo(move || {
        let catalog = workspace.catalog.read();
        (
            offers(&catalog, "group.list") && offers(&catalog, "instance.list"),
            offers(&catalog, "game.get"),
        )
    });
    let (mut entries, entries_delay) = crate::live::reads::use_kept(move || async move {
        if !directory() {
            return Ok(Listing::default());
        }
        live::wait_until_visible().await;
        listing(&client(), "", "").await
    });
    let mut titles = use_signal(GroupNames::new);
    let (mut servers, servers_delay) = crate::live::reads::use_kept(move || async move {
        if !server_access().0 {
            return Ok(Vec::new());
        }
        live::wait_until_visible().await;
        let (servers, groups) = servers(workspace, network).await?;
        if *titles.peek() != groups {
            titles.set(groups);
        }
        Ok(servers)
    });
    // One small read when the number of waiting players changes. Which game
    // is optional: a failure leaves "In the waiting area".
    let waiting = use_memo(move || {
        let entries = entries.read();
        let Some(Ok(listing)) = &*entries else {
            return 0;
        };
        listing.players.iter().filter(|entry| waits(entry)).count()
    });
    let queues = super::use_allowed("queue.inspect");
    let waiting_for = use_resource(move || async move {
        let count = waiting();
        if count == 0 || !queues() {
            return None;
        }
        let group = crate::queues::sole_game(&client(), network, count)
            .await
            .ok()??;
        titles.read().get(&group).cloned()
    });
    // A replay can contain a change for each join, transfer and departure.
    // Keep acknowledging the stream but refresh the two directory reads once
    // per burst and only when this page is visible.
    let mut dirty = use_signal(|| false);
    use_future(move || async move {
        loop {
            live::wait(400).await;
            live::wait_until_visible().await;
            if *dirty.peek() {
                dirty.set(false);
                entries.restart();
            }
        }
    });
    use_future(move || async move {
        if !offers(&workspace.catalog.peek(), DIRECTORY) {
            return;
        }
        let mut after = 0;
        loop {
            live::wait_until_visible().await;
            let socket = client().events(DIRECTORY, after).await;
            let error = match socket {
                Ok(mut stream) => loop {
                    match stream.recv().await {
                        Ok(event) => {
                            after = event.cursor;
                            dirty.set(true);
                        }
                        Err(error) => break error,
                    }
                },
                Err(error) => error,
            };
            match error.code {
                atoll_types::ErrorCode::Unauthorized => {
                    workspace.expired.call(());
                    return;
                }
                atoll_types::ErrorCode::Forbidden => {
                    dirty.set(false);
                    entries.cancel();
                    entries.set(Some(Err(error)));
                    return;
                }
                _ => {}
            }
            live::interval().await;
            entries.restart();
        }
    });
    use_future(move || async move {
        loop {
            super::minute().await;
            if !servers.pending() {
                servers.restart();
            }
        }
    });
    let names = player::use_names();
    let router = router();
    let address = use_memo(move || router.full_route_string());
    use_context_provider(|| Roster {
        network,
        tab,
        address,
        entries,
        entries_delay,
        servers,
        servers_delay,
        searched,
        query,
        server_filter,
        moved,
        names,
        waiting_for,
    })
}

#[component]
pub(crate) fn Desk(tab: Tab, children: Element) -> Element {
    let workspace = use_context::<Workspace>();
    let Some(network) = workspace.network else {
        return rsx! { EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
        guidance: "Select a network to see its players.",
        action: rsx! { Button { label: "Choose network", on_press: workspace.switch_network } } } };
    };
    super::history::use_clock();
    let workload = support::use_workload();
    let decisions = super::change::use_decisions();
    let (support, reports) = workload.counts();
    let reports = if offers(&workspace.catalog.read(), support::timeline::LIST) {
        reports
    } else {
        0
    };
    let roster = use_roster(tab, network, workspace);
    let tabs = Tab::ALL
        .into_iter()
        .filter(|t| t.available(workspace))
        .map(|t| PageTab {
            label: t.label().into(),
            href: t.href(network),
            waiting: if t == Tab::Inbox {
                support.saturating_add(reports)
            } else {
                0
            },
        })
        .collect::<Vec<_>>();
    let nav = use_navigator();
    let selected = roster.selected();
    let allowed = tab.available(workspace);
    let search = offers(&workspace.catalog.read(), "player.lookup");
    rsx! {
        div { class: "players-desk",
            onkeydown: move |event| {
                if event.key() == Key::Escape && !event.is_composing()
                    && event.default_action_enabled() && roster.selected().is_some() {
                    event.prevent_default();
                    event.stop_propagation();
                    nav.push(roster.base());
                }
            },
            div { class: "players-main", "data-tab": tab.label(),
                PageHead { title: "Players", actions: search.then(|| rsx! { Search {} }) }
                if tabs.len() > 1 { PageTabs { label: "Players", current: tab.href(network), tabs } }
                {decisions.notices(network)}
                if !allowed {
                    EmptyState { kind: EmptyKind::MissingAccess, title: "{tab.label()} unavailable",
                        guidance: "Ask an administrator for access to this part of Players." }
                } else {
                    {crate::live::reads::warning(roster.entries_delay, "online players")}
                    {crate::live::reads::warning(roster.servers_delay, "server names")}
                    {workload.summary_notice()}
                    {crate::live::reads::warning(workload.tickets_delay, "conversations")}
                    {children}
                }
            }
            if let Some(id) = selected {
                for key in [id] {
                    SidePanel { key: "{key}", title: "Player", on_close: move |_| { nav.push(roster.base()); },
                        if let Ok(reference) = key.parse() {
                            player::Profile { reference }
                        } else {
                            p { role: "alert", "This player link is invalid. Look up the player by name." }
                        }
                    }
                }
            }
        }
        if offers(&workspace.catalog.read(), "observe.get") {
            super::observation::Observation {}
        }
    }
}

/// Suggestions come from the already authorized live roster. Keep a
/// reference rather than a row index while joins and departures reorder it.
fn online_matches(roster: Roster) -> Vec<Entry> {
    let query = roster.query.read().trim().to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let entries = roster.entries.read();
    let Some(Ok(list)) = &*entries else {
        return Vec::new();
    };
    list.players
        .iter()
        .filter(|row| row.name.to_ascii_lowercase().starts_with(&query))
        .take(6)
        .cloned()
        .collect()
}

#[cfg(target_arch = "wasm32")]
fn focus_search() {
    use web_sys::wasm_bindgen::JsCast;
    if let Some(input) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("player-name"))
        .and_then(|element| element.dyn_into::<web_sys::HtmlInputElement>().ok())
    {
        let _ = input.focus();
    }
}

#[component]
fn Search() -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let mut roster = use_context::<Roster>();
    let nav = use_navigator();
    let mut problem = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);
    let mut attempt = use_signal(|| 0u64);
    let mut expanded = use_signal(|| false);
    let mut selected = use_signal(|| None::<PlayerRef>);
    // The search box of Studio sent somebody here, perhaps with a name.
    let lookup = use_context::<crate::workspace::Lookup>().0;
    use_effect(move || {
        let mut lookup = lookup;
        if roster.tab != Tab::Players || lookup.read().is_none() {
            return;
        }
        let Some(text) = lookup.write().take() else {
            return;
        };
        if roster.selected().is_some() {
            nav.push(roster.base());
        }
        attempt += 1;
        pending.set(false);
        problem.set(None);
        roster.query.set(text);
        #[cfg(target_arch = "wasm32")]
        spawn(async {
            // The frame moves the focus to a new page first.
            live::wait(50).await;
            focus_search();
        });
    });
    let choices = roster.server_choices();
    let choose_server = roster.tab == Tab::Players
        && (choices.len() > 4 || !roster.server_filter.read().is_empty());
    let matches = online_matches(roster);
    let visible = expanded() && !matches.is_empty() && roster.tab != Tab::Players;
    let choose = use_callback(move |(reference, name): (PlayerRef, String)| {
        attempt += 1;
        pending.set(false);
        expanded.set(false);
        selected.set(None);
        problem.set(None);
        roster.searched.set(Some((reference, name)));
        if roster.selected().as_deref() != Some(&reference.to_string()) {
            nav.push(roster.profile(reference));
        }
    });
    let keyboard = move |event: KeyboardEvent| {
        if event.is_composing() || !event.default_action_enabled() {
            return;
        }
        match event.key() {
            Key::Escape if visible => {
                expanded.set(false);
                selected.set(None);
            }
            Key::ArrowUp | Key::ArrowDown if roster.tab != Tab::Players => {
                let rows = online_matches(roster);
                if rows.is_empty() {
                    return;
                }
                let index = rows
                    .iter()
                    .position(|row| Some(row.reference) == selected());
                let next = if event.key() == Key::ArrowDown {
                    index.map_or(0, |i| (i + 1) % rows.len())
                } else {
                    index.filter(|i| *i != 0).unwrap_or(rows.len()) - 1
                };
                expanded.set(true);
                selected.set(Some(rows[next].reference));
            }
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    };
    rsx! {
        if choose_server {
            div { class: "players-server-select",
                Select { id: "player-server", label: "Server", value: (roster.server_filter)(), options: choices,
                    on_select: move |value| roster.server_filter.set(value) }
            }
        }
        form { id: "find-player", class: "players-search", role: "search",
            aria_label: "Find a player", aria_busy: "{pending}", autocomplete: "off",
            onkeydown: keyboard,
            onsubmit: move |event| {
                event.prevent_default();
                if let Some(row) = online_matches(roster).into_iter().find(|row| Some(row.reference) == selected()) {
                    choose.call((row.reference,row.name));
                    return;
                }
                let name = (roster.query)().trim().to_owned();
                if name.is_empty() || pending() { return; }
                let token = attempt();
                pending.set(true);
                problem.set(None);
                spawn(async move {
                    let result = client().read("player.lookup", &json!({"name": name})).await;
                    if *attempt.peek() != token { return; }
                    pending.set(false);
                    match result {
                        Ok(found) => choose.call((found.output, name)),
                        Err(error) if error.code == atoll_types::ErrorCode::Unauthorized => workspace.expired.call(()),
                        Err(error) if error.code == atoll_types::ErrorCode::NotFound => {
                            if roster.tab == Tab::Players {
                                // A prefix can have several matches in the table.
                                expanded.set(false);
                            } else {
                                problem.set(Some("Choose an online match or enter a full name. Search Players for earlier visits.".into()));
                            }
                        },
                        Err(_) => problem.set(Some("Couldn’t look up this player. Try again.".into())),
                    }
                });
            },
            TextField { id: "player-name", label: "Find a player", value: (roster.query)(),
                placeholder: "Find a player", autocomplete: "off", clearable: true, kind: TextKind::Search,
                icon: Glyph::Search, error: problem(), on_edit: move |value: String| {
                    attempt += 1;
                    pending.set(false);
                    problem.set(None);
                    expanded.set(!value.trim().is_empty());
                    selected.set(None);
                    roster.query.set(value);
                } }
            if visible {
                ul { class: "players-matches", aria_label: "Online matches",
                    for row in matches {
                        li { key: "{row.reference}",
                            button { r#type: "button", id: "match-{row.reference}",
                                class: if selected() == Some(row.reference) { "players-selected" },
                                aria_current: (selected() == Some(row.reference)).then_some("true"),
                                onclick: {
                                    let candidate = (row.reference, row.name.clone());
                                    move |_| choose.call(candidate.clone())
                                },
                                strong { "{row.name}" }
                                span { class: "ui-caption", "{roster.location(&row)}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Replica;
    use atoll_types::InstanceId;

    #[test]
    fn stopped_and_rollout_copies_do_not_change_names() {
        let game = GroupId::generate();
        let lobby = GroupId::generate();
        let instance = |group_id: GroupId, intent: &str, phase: &str| -> Replica {
            serde_json::from_value(json!({
                "id": InstanceId::generate(), "group_id":group_id, "intent":intent, "phase":phase,
                "generation":1, "port":25565, "revision":1, "node_id":atoll_types::NodeId::generate()
            })).unwrap()
        };
        let mut canary = instance(game, "run", "ready");
        canary.canary = true;
        let mut retiring = instance(lobby, "run", "allocated");
        retiring.retiring = true;
        let names = server_names(
            vec![
                ServerGroup {
                    id: game,
                    name: "Ghost House".into(),
                },
                ServerGroup {
                    id: lobby,
                    name: "lobby".into(),
                },
            ],
            vec![
                canary,
                retiring,
                instance(game, "run", "ready"),
                instance(game, "stop", "stopped"),
                instance(lobby, "run", "allocated"),
                instance(lobby, "drain", "ready"),
                instance(lobby, "run", "ready"),
            ],
            &crate::words::ServerNames::default(),
        );
        assert_eq!(
            names
                .into_iter()
                .map(|server| server.name)
                .collect::<Vec<_>>(),
            ["Ghost House", "lobby 1", "lobby 2"]
        );
    }
}
