//! Group and copy routes share one surface. Keys isolate network, selected
//! server and generation so a draft command cannot follow a replacement.
use atoll_client::Client;
use atoll_types::{ApiError, GroupId, InstanceId, NetworkId, Timestamp};
use atoll_ui::{
    Button, Choice, DropdownMenu, MenuItem, Scope, Select,
    page::{BackLink, PageHead, PageTab, PageTabs, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::json;

use super::{
    ChangeDialog, GroupInfo, Proposal, Replica,
    failed::DidNotStart,
    files::FileBrowser,
    groups::{ChooseNetwork, MissingAccess, ScaleDialog, ServerLink, allowed, release_warning},
    overview::Overview,
    read,
    settings::Settings,
    streams::ConsoleView,
    summary::{GroupRow, Square, Titles, ordinary},
    versions::VersionDialog,
};
use crate::{Route, control, live, workspace::Session};

const TABS: [(&str, &str); 3] = [
    ("overview", "Overview"),
    ("console", "Console"),
    ("files", "Files"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Selection {
    pub copy: Option<InstanceId>,
    tab: Option<String>,
    path: Option<String>,
    file: Option<String>,
}

impl Selection {
    fn tab(&self) -> &'static str {
        match self.tab.as_deref() {
            Some("logs") => "console",
            Some(value) => TABS
                .iter()
                .find(|(tab, _)| *tab == value)
                .map_or("overview", |t| t.0),
            None => "overview",
        }
    }

    fn destination(&self, network: NetworkId, group: GroupId, name: &str) -> Route {
        let tab = (name != "overview").then_some(name);
        if let Some(copy) = self.copy {
            Route::instance(Some(network), group, copy, tab, None, None)
        } else {
            Route::group_tab(Some(network), group, tab)
        }
    }
}

#[component]
pub(crate) fn GroupScreen(group: String, tab: Option<String>) -> Element {
    rsx! { ServerScreen { group, selection: Selection { tab, ..Default::default() } } }
}

#[component]
pub(crate) fn InstanceScreen(
    group: String,
    instance: String,
    view: Option<String>,
    path: Option<String>,
    file: Option<String>,
) -> Element {
    let Ok(copy) = instance.parse() else {
        return rsx! { MissingServer {} };
    };
    rsx! { ServerScreen { group, selection: Selection { copy: Some(copy), tab: view, path, file } } }
}

#[component]
fn MissingServer() -> Element {
    let session = use_context::<Session>();
    rsx! { p { "That server could not be found. Check the link or choose a server." }
    Button { label: "Open servers", href: Route::groups(session.network).to_string(), shell_link: true } }
}

#[component]
fn ServerScreen(group: String, selection: Selection) -> Element {
    let session = use_context::<Session>();
    let games = use_memo(move || allowed(&session, "game.get"))();
    let Some(network) = session.network else {
        return rsx! { ChooseNetwork {} };
    };
    let Ok(group) = group.parse::<GroupId>() else {
        return rsx! { MissingServer {} };
    };
    if !allowed(&session, "group.get") || !allowed(&session, "instance.list") {
        return rsx! { MissingAccess {} };
    }
    let estimate = allowed(&session, "group.scaling.plan");
    rsx! {
        for selected in [selection] {
            Server { key: "{network}-{group}-{selected.copy:?}-{estimate}-{games}", network, group, selection: selected, estimate, games }
        }
    }
}

pub(crate) async fn prefetch(session: Session, network: NetworkId, group: GroupId) {
    if !allowed(&session, "group.get") || !allowed(&session, "instance.list") {
        return;
    }
    let games = allowed(&session, "game.get");
    let estimate = allowed(&session, "group.scaling.plan");
    session
        .query(
            "group.get",
            json!({"network_id":network,"group_id":group,"estimate":estimate,"games":games}),
        )
        .warm(async move {
            load(
                &(session.client)(),
                network,
                group,
                estimate,
                games,
                &mut Titles::default(),
            )
            .await
        })
        .await;
}

async fn load(
    client: &Client,
    network: NetworkId,
    id: GroupId,
    estimate: bool,
    games: bool,
    titles: &mut Titles,
) -> Result<GroupRow, ApiError> {
    let input = json!({"network_id":network, "group_id":id});
    let mut group = read::<GroupInfo>(client, "group.get", &input).await?;
    let copies = control::list::<Replica>(client, "instance.list", input.clone()).await?;
    // The full projection may be unavailable e.g. while deploying. An
    // optional forecast must never take down the console or history.
    if estimate
        && matches!(group.policy, control::Policy::ReadyBuffer { .. })
        && let Ok(view) =
            read::<super::scaling::Scaling>(client, "group.scaling.plan", &input).await
    {
        group.target = Some(view.plan.target);
    }
    let names = titles
        .get(client, games.then_some(group.name.as_str()))
        .await?;
    Ok(GroupRow::new(group, copies, Timestamp::now()).named(names))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Rules,
    Count,
    Restart,
    Upgrade,
    Stop(InstanceId, u64),
    Drain(InstanceId, u64),
}

#[component]
fn Server(
    network: NetworkId,
    group: GroupId,
    selection: Selection,
    estimate: bool,
    games: bool,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (state, mut refresh, verified) = super::polling::use_list(
        session.query(
            "group.get",
            json!({"network_id":network,"group_id":group,"estimate":estimate,"games":games}),
        ),
        15_000,
        async move |client, titles: &mut Titles| {
            load(&client, network, group, estimate, games, titles).await
        },
    );
    let mut change = use_signal(|| None::<(Proposal, Option<GroupInfo>)>);
    let mut modal = use_signal(|| None::<Action>);
    let mut requested = use_signal(|| None::<Action>);
    let editing = selection.tab.as_deref() == Some("settings");
    super::polling::use_verify(
        editing || requested().is_some() || modal().is_some(),
        state,
        verified,
        refresh,
    );
    let snapshot = state.read();
    let permissions = Rights::for_session(&session);
    let restart = use_callback(move |()| modal.set(Some(Action::Restart)));
    let navigator = use_navigator();
    let rules = allowed(&session, "group.scaling.set");
    let settings = selection.destination(network, group, "settings");
    let overview = selection.destination(network, group, "overview");
    let count = use_callback(move |()| {
        let pending = matches!(&state.peek().value, Some(row) if row.group.rollout.as_ref().is_some_and(|update| update.pending()));
        if rules || !permissions.scale || pending {
            navigator.push(settings.clone());
        } else {
            modal.set(Some(Action::Count));
        }
    });
    let mut actions = Vec::new();
    if let Some(row) = &snapshot.value
        && snapshot.error.is_none()
        && selection.copy.is_none()
        && modal().is_none()
        && change.read().is_none()
        && !row
            .group
            .rollout
            .as_ref()
            .is_some_and(|update| update.pending())
    {
        let name = &row.group.name;
        if permissions.restart && super::groups::restartable(row) {
            actions.push(crate::actions::Action::callback(
                format!("Restart {name}"),
                "Server",
                atoll_ui::Glyph::Retry,
                restart,
            ));
        }
        if permissions.scale || rules {
            actions.push(crate::actions::Action::callback(
                format!("Change how many run · {name}"),
                "Server copies",
                atoll_ui::Glyph::Servers,
                count,
            ));
        }
    }
    crate::actions::use_actions(actions);
    // Resolve a press against this visit's copy lifetime. A replacement
    // process with the same ID must not inherit the earlier intent.
    use_effect(move || {
        if !verified() {
            return;
        }
        let Some(intent) = requested() else { return };
        requested.set(None);
        match intent {
            Action::Stop(id, generation) | Action::Drain(id, generation) => {
                let current = state.peek();
                if current.error.is_none()
                    && let Some(row) = &current.value
                    && let Some(copy) = row
                        .replicas
                        .iter()
                        .find(|r| r.base.id == id && r.generation == generation && r.active())
                {
                    let request = shutdown(network, row, copy, matches!(intent, Action::Stop(..)));
                    change.set(Some((request, None)));
                }
            }
            Action::Rules => count.call(()),
            other => modal.set(Some(other)),
        }
    });
    let Some(row) = &snapshot.value else {
        return match &snapshot.error {
            None => rsx! { Waiting { what:"Server" } },
            Some(error) => rsx! {
                Trouble {title:"Couldn’t load the server", body:super::failure(error),on_retry:move |_| refresh.restart()}
                Button { label: "Open servers", shell_link: true, href: Route::groups(Some(network)).to_string() }
            },
        };
    };
    let selected = selection
        .copy
        .and_then(|id| row.replicas.iter().find(|r| r.base.id == id));
    if selection.copy.is_some() && selected.is_none() {
        return rsx! { MissingServer {} };
    }
    let current = selection.tab();
    let earlier = selection.tab.as_deref() == Some("history");
    let close = overview.clone();
    let fresh = snapshot.error.is_none();
    let connected = verified() && fresh && session.connected();
    let action = move |intent| requested.set(Some(intent));
    rsx! {
        ServerHead { network, row: row.clone(), selection: selection.clone(), permissions,
            enabled: fresh, on_action: action }
        if let Some(at)=snapshot.stale_since() {
            live::RefreshNotice {last_success:at,on_retry:move |_|refresh.restart()}
        }
        {release_warning(&row.group)}
        if selection.copy.is_none() && current == "overview" && row.status() == atoll_ui::Status::Failed {
            DidNotStart { network, row:row.clone(), scope:scope(network,row,None), connected,
                startable:allowed(&session,"group.reconcile") && !row.group.rollout.as_ref().is_some_and(|update| update.pending()),
                console:permissions.console, on_review:move |input| change.set(Some((input, None))),
                on_started:move |_| refresh.restart() }
        }
        match current {
            "console" | "files" => rsx! { Workspace { network, row: row.clone(), selection: selection.clone(), connected } },
            _ => rsx! {
                div { class:"servers-work",
                    div { class:"servers-main",
                        Overview { network, row:row.clone(), copy:selection.copy, earlier, editing,
                            editable:rules || permissions.scale, on_count:count }
                    }
                    if editing && verified() {
                        Settings { network, row: row.clone(), copy: selection.copy, enabled: connected,
                            on_close:move |_| {navigator.replace(close.clone());},
                            on_review: {
                                let shown = row.group.clone();
                                move |input| change.set(Some((input, Some(shown.clone()))))
                            } }
                    }
                }
            },
        }
        match modal().filter(|_| verified()) {
            Some(Action::Count) if permissions.scale => rsx! {
                ScaleDialog { network, row: row.clone(), enabled:connected, scope: scope(network, row, None),
                    on_dismiss: move |_| modal.set(None), on_review: move |proposal| { modal.set(None); change.set(Some((proposal, None))); } }
            },
            Some(action @ (Action::Restart | Action::Upgrade)) if permissions.versions => rsx! {
                VersionDialog { network, row: row.clone(), restart: action == Action::Restart,
                    connected, on_cancel: move |_| modal.set(None),
                    on_applied: move |_| { modal.set(None); refresh.restart(); } }
            },
            _ => rsx! {},
        }
        if verified() && let Some((proposal, base)) = change() && allowed(&session, proposal.operation) {
            ChangeDialog { client, proposal, connected, base, on_close: move |_| change.set(None), on_applied: move |_| {
                if editing { navigator.replace(overview.clone()); }
                refresh.restart();
            } }
        }
    }
}

pub(super) fn scope(network: NetworkId, row: &GroupRow, replica: Option<&Replica>) -> Scope {
    Scope {
        network: network.to_string(),
        environment: row.group.environment.clone(),
        target: replica.map_or_else(|| row.group.name.clone(), |r| row.name(r)),
    }
}

fn shutdown(network: NetworkId, row: &GroupRow, replica: &Replica, stop: bool) -> Proposal {
    let scope = scope(network, row, Some(replica));
    Proposal {
        title: if stop {
            format!("Stop {} now", scope.target)
        } else {
            format!("Let players finish on {}", scope.target)
        },
        operation: if stop {
            "instance.stop"
        } else {
            "instance.drain"
        },
        input: json!({"network_id":network,"group_id":row.group.id,"instance_id":replica.base.id,"generation":replica.generation}),
        scope,
        destructive: stop,
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Rights {
    scale: bool,
    drain: bool,
    stop: bool,
    versions: bool,
    restart: bool,
    console: bool,
    files: bool,
}

impl Rights {
    fn for_session(session: &Session) -> Self {
        let can = |op| allowed(session, op);
        let versions = can("group.rollout.begin") && can("template.list");
        Self {
            scale: can("group.scale"),
            drain: can("instance.drain"),
            stop: can("instance.stop"),
            versions,
            restart: versions && can("template.publish"),
            console: can("instance.logs"),
            files: can("instance.files.list"),
        }
    }
}

fn menu(row: &GroupRow, copy: Option<InstanceId>, rights: Rights) -> (Vec<MenuItem>, Vec<Action>) {
    let active = row
        .replicas
        .iter()
        .filter(|r| r.active() && copy.is_none_or(|id| r.base.id == id))
        .collect::<Vec<_>>();
    let mut items = Vec::new();
    let mut actions = Vec::new();
    if copy.is_none() {
        items.push(MenuItem::new(actions.len().to_string(), "How many run?"));
        actions.push(Action::Rules);
    }
    if rights.scale
        && copy.is_none()
        && matches!(row.group.policy, control::Policy::ReadyBuffer { .. })
        && !row
            .group
            .rollout
            .as_ref()
            .is_some_and(|update| update.pending())
    {
        items.push(MenuItem::new(
            actions.len().to_string(),
            "Set a temporary count",
        ));
        actions.push(Action::Count);
    }
    for (available, stop, label) in [
        (rights.stop, true, "Stop now"),
        (rights.drain, false, "Let players finish, then stop"),
    ] {
        if available && !active.is_empty() {
            let entries = active
                .iter()
                .map(|r| {
                    let index = actions.len();
                    actions.push(if stop {
                        Action::Stop(r.base.id, r.generation)
                    } else {
                        Action::Drain(r.base.id, r.generation)
                    });
                    MenuItem::new(
                        index.to_string(),
                        if active.len() == 1 {
                            label.to_owned()
                        } else {
                            row.name(r)
                        },
                    )
                })
                .collect::<Vec<_>>();
            if entries.len() == 1 {
                items.extend(entries);
            } else {
                items.push(MenuItem::new(format!("select-{stop}"), label).submenu(entries));
            }
        }
    }
    if rights.versions && copy.is_none() {
        items.push(MenuItem::new(
            actions.len().to_string(),
            "Put a new version on it",
        ));
        actions.push(Action::Upgrade);
    }
    (items, actions)
}

#[component]
fn ServerHead(
    network: NetworkId,
    row: GroupRow,
    selection: Selection,
    permissions: Rights,
    enabled: bool,
    on_action: EventHandler<Action>,
) -> Element {
    let group = &row.group;
    let selected = selection
        .copy
        .and_then(|id| row.replicas.iter().find(|r| r.base.id == id));
    let (title, back, state) = if let Some(copy) = selected {
        (
            row.name(copy),
            BackLink {
                label: group.name.clone(),
                href: Route::group(Some(network), group.id).to_string(),
            },
            copy.state(),
        )
    } else {
        (
            group.name.clone(),
            BackLink {
                label: "Servers".into(),
                href: Route::groups(Some(network)).to_string(),
            },
            row.state(),
        )
    };
    let (mood, text) = state;
    let quiet = ordinary(mood);
    // A server that is off has no players to count.
    let players = selected
        .map_or_else(
            || row.replicas.iter().any(|r| !r.base.phase.terminal()),
            |copy| !copy.base.phase.terminal(),
        )
        .then(|| row.audience(selected));
    let session = use_context::<Session>();
    let game = row.game.as_ref().map(|game| {
        let href = crate::games::available(&session.catalog.read())
            .then(|| Route::games(Some(network), Some(game.key.clone())).to_string());
        (game.name.clone(), href)
    });
    let (items, actions) = menu(&row, selection.copy, permissions);
    let current = selection
        .destination(network, group.id, selection.tab())
        .to_string();
    let tabs = TABS
        .iter()
        .filter(|(id, _)| match *id {
            "console" => permissions.console,
            "files" => permissions.files,
            _ => true,
        })
        .map(|(id, label)| PageTab {
            label: (*label).into(),
            href: selection.destination(network, group.id, id).to_string(),
            waiting: 0,
        })
        .collect::<Vec<_>>();
    let active = super::groups::restartable(&row);
    rsx! {
        PageHead { title: title.clone(), back,
            summary: rsx! {
                if let Some((name, href)) = game {
                    p { class: "servers-game",
                        if let Some(href) = href {
                            Link { to: href, "Server of the game {name}" span { aria_hidden: "true", " ›" } }
                        } else { "Server of the game {name}" }
                    }
                }
                div { class: "servers-summary",
                    if quiet { Square { mood, text } } else { StateText { mood, text } }
                    if let Some(players) = players {
                        span { if !quiet { "· " } "{players}" }
                    }
                }
            },
            actions: rsx! {
                if selection.copy.is_none() && permissions.restart && active {
                    Button { label: "Restart", disabled: !enabled, on_press: move |_| on_action.call(Action::Restart) }
                }
                if !items.is_empty() {
                    DropdownMenu { id:"server-actions", label: "⋯", subject:title, disabled:!enabled, items,
                        on_select: move |item:String| {
                            if let Some(action) = item.parse::<usize>().ok().and_then(|i| actions.get(i)) { on_action.call(*action); }
                        } }
                }
            }
        }
        PageTabs { label: "Server pages", current, tabs }
    }
}

#[component]
fn Workspace(network: NetworkId, row: GroupRow, selection: Selection, connected: bool) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let nav = use_navigator();
    let files = selection.tab() == "files";
    let view = selection.tab();
    let group_id = row.group.id;
    let can_read = allowed(&session, "instance.files.read");
    let can_run = allowed(&session, "instance.console.send");
    if !allowed(
        &session,
        if files {
            "instance.files.list"
        } else {
            "instance.logs"
        },
    ) {
        return rsx! { p { "Ask an administrator for access to this page." } };
    }
    let candidates: Vec<_> = row
        .replicas
        .iter()
        .filter(|r| !r.base.phase.terminal() || Some(r.base.id) == selection.copy)
        .collect();
    let target = match selection.copy {
        Some(id) => candidates.iter().copied().find(|r| r.base.id == id),
        None => candidates
            .iter()
            .copied()
            .find(|r| r.running())
            .or_else(|| candidates.first().copied()),
    };
    let Some(copy) = target else {
        return saved_copies(network, &row, view);
    };
    let instance_id = copy.base.id;
    let scope = scope(network, &row, Some(copy));
    rsx! {
        if candidates.len() > 1 {
            Select { id: "server-copy", label: "Server", value: instance_id.to_string(),
                options: candidates.iter().map(|r| Choice::new(r.base.id.to_string(),row.name(r))).collect::<Vec<_>>(),
                on_select: move |value:String| if let Ok(id) = value.parse::<InstanceId>() {
                    nav.push(Route::instance(Some(network),group_id,id,Some(view),None,None));
                }
            }
        }
        if files {
            for current in [copy] {
                FileBrowser { key: "{instance_id}-{current.generation}-{can_read}", client, network, group_id, instance_id,
                    can_read, path: selection.path.clone().unwrap_or_default(), file: selection.file.clone() }
            }
        } else {
            for current in [copy] {
                ConsoleView { key: "{instance_id}-{current.generation}-{can_run}", client, network, group_id,
                    replica: current.clone(), group: row.group.name.clone(), scope: scope.clone(), can_run, connected }
            }
        }
    }
}

// A stopped server has no live default target. Link to the requested tool
// on an explicit copy, even when technical details are switched off.
fn saved_copies(network: NetworkId, row: &GroupRow, view: &str) -> Element {
    use crate::staff::history::{day, label};
    let mut copies = row
        .replicas
        .iter()
        .filter(|r| r.base.phase.terminal())
        .collect::<Vec<_>>();
    if copies.is_empty() {
        return rsx! { p { "This server has no copies yet." } };
    }
    copies.sort_by_key(|r| std::cmp::Reverse(r.transitions.last().map(|t| t.at)));
    let today = day(Timestamp::now());
    rsx! {
        section { class:"servers-events",
            h2 { "Older copies" }
            ul { class:"servers-history",
                for (index,r) in copies.into_iter().enumerate() {
                    li { key:"{r.base.id}",
                        ServerLink { label:format!("{} · {}",row.name(r),r.state().1),
                            href:Route::instance(Some(network),row.group.id,r.base.id,Some(view),None,None).to_string() }
                        if let Some(step) = r.transitions.last() {
                            time { datetime:step.at.to_string(), "{label(&day(step.at),&today)} at {super::history::clock(step.at)}" }
                        } else { span { class:"servers-note", "Copy {index + 1}" } }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::super::tests::row;
    use super::*;

    #[test]
    fn a_stopped_server_keeps_both_tools_available_without_enabling_diagnostics() {
        let mut row = row();
        let network = NetworkId::generate();
        for r in &mut row.replicas {
            r.base.phase = control::Phase::Stopped;
        }
        for view in ["files", "console"] {
            let html = dioxus::ssr::render_element(saved_copies(network, &row, view));
            for r in &row.replicas {
                let path = Route::instance(
                    Some(network),
                    row.group.id,
                    r.base.id,
                    Some(view),
                    None,
                    None,
                )
                .to_string()
                .replace('&', "&#38;");
                assert!(html.contains(&path), "{path}: {html}");
            }
        }
    }

    #[test]
    fn old_log_links_and_all_tabs_stay_on_the_requested_copy() {
        let row = row();
        let id = row.replicas[0].base.id;
        let network = NetworkId::generate();
        let selection = Selection {
            copy: Some(id),
            tab: Some("logs".into()),
            ..Selection::default()
        };
        assert_eq!(selection.tab(), "console");
        for (tab, _) in TABS {
            let route = selection.destination(network, row.group.id, tab);
            assert_eq!(route.network(), Ok(Some(network)));
            assert!(route.to_string().contains(&format!("/instances/{id}")));
        }
    }

    #[test]
    fn actions_require_the_grant_and_pin_the_selected_generation() {
        let mut row = row();
        let target = &row.replicas[0];
        let id = target.base.id;
        let generation = target.generation;
        // Everybody may read how many run. Changing it needs the grant.
        assert!(menu(&row, None, Rights::default()).1 == [Action::Rules]);
        assert!(menu(&row, Some(id), Rights::default()).1.is_empty());
        let rights = Rights {
            drain: true,
            versions: true,
            ..Rights::default()
        };
        let actions = menu(&row, Some(id), rights).1;
        assert!(actions == [Action::Drain(id, generation)]);
        let request = shutdown(NetworkId::generate(), &row, target, false);
        assert_eq!(request.operation, "instance.drain");
        assert_eq!(request.input["generation"], generation);
        assert_eq!(request.input["instance_id"], json!(id));
        row.replicas[0].base.phase = control::Phase::Stopped;
        assert!(menu(&row, Some(id), rights).1.is_empty());
        assert!(menu(&row, None, rights).1.contains(&Action::Upgrade));
    }
}
