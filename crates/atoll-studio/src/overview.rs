//! Home shows the state of this network and the next actions the operator can take.

mod about;
mod changes;
mod data;
mod model;
mod places;
mod reports;
mod steps;
mod support;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::{NetworkId, Timestamp};
use atoll_ui::{
    Button, Glyph, Icon, ReadState, Sheet, ShellNavigation, format_number,
    page::{Ago, Figure, PageHead, Trouble, Waiting},
};
use dioxus::prelude::*;

use crate::{
    Route,
    actions::{self, Action},
    insights,
    live::{self, Snapshot},
    workspace::Session,
};

#[allow(unused_imports, reason = "The Settings page mounts this component")]
pub(crate) use about::AboutInstallation;
pub(crate) use about::reading;
use data::{Access, Facts};
use model::{Home, Need};
use places::OpenPlaces;

#[component]
pub(super) fn OverviewScreen() -> Element {
    let session = use_context::<Session>();
    // Losing a grant also drops its cached readings and outstanding requests.
    let access = use_memo(move || Access::new(&session.catalog.read()))();
    let key = format!("{:?}/{access:?}", session.network);
    rsx! { for key in [key] { Now { key: "{key}", access: access.clone() } } }
}

#[component]
fn Now(access: Access) -> Element {
    let session = use_context::<Session>();
    let installation = use_hook(crate::origin_client);
    let facts = use_signal(Facts::default);
    let setup = use_hook(|| {
        session
            .network
            .filter(|&id| steps::eligible(id, &access, Timestamp::now()))
    });
    let mut closed = use_signal(|| setup.is_none());
    let permissions = access.clone();
    let mut refresh = use_future(move || {
        let access = permissions.clone();
        let installation = installation.clone();
        async move {
            for pass in
                std::iter::once(data::Pass::Initial).chain(data::BACKGROUND.into_iter().cycle())
            {
                live::wait_until_visible().await;
                let show_steps = !*closed.peek();
                if data::refresh(
                    session,
                    installation.clone(),
                    &access,
                    facts,
                    show_steps,
                    pass,
                )
                .await
                .is_err()
                {
                    session.expired.call(());
                    return;
                }
                live::wait(data::INTERVAL_MS).await;
            }
        }
    });
    let retry = use_callback(move |()| {
        if !session.connected() {
            session.retry.call(());
        }
        refresh.restart();
    });
    let facts = facts.read();
    let live = session.live.read();
    let join = live.join.as_ref();
    let home = Home::new(&facts, &access, session.network, join, Timestamp::now());
    crate::workspace::use_home_count(
        home.needs.len(),
        home.needs
            .iter()
            .filter(|need| need.priority != model::Priority::Waiting)
            .count(),
    );
    let steps = setup
        .filter(|_| !closed())
        .and_then(|id| steps::checklist(&facts, &home, id));
    let complete = steps
        .as_ref()
        .is_some_and(|items| items.iter().all(|item| item.done));
    let started = steps.is_some();
    use_effect(use_reactive(
        (&started, &complete),
        move |(started, complete)| {
            if started && let Some(id) = setup {
                steps::remember(id, complete);
                if complete {
                    closed.set(true);
                }
            }
        },
    ));
    actions::use_actions(need_actions(&home.needs));

    let choose = session.network.is_none();
    let create = matches!(&*session.networks.read(), ReadState::Empty)
        && session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "network.create");
    rsx! {
        section { class: "studio-home", aria_label: "Network overview",
            HomeTools {}
            {heading(&facts, &home, started && !complete)}
            div { class: "home-sections",
                if let Some(last_success) = facts.stale_since() {
                    live::RefreshNotice { last_success, on_retry: retry }
                } else if !facts.failures.is_empty() && live.updates_available() {
                    Trouble {
                        title: "Some information is missing",
                        body: format!("Couldn’t load {}.", facts.failures.iter().copied().collect::<Vec<_>>().join(", ")),
                        on_retry: retry,
                    }
                }
                if choose {
                    if create {
                        section {
                            h2 { "No networks yet" }
                            p { "Create a network to start your first lobby." }
                            Button { label: "Create a network", shell_link: true,
                                href: Route::NetworkSettings { network: None, open: None }.to_string() }
                        }
                    } else {
                        div { Button { label: "Choose a network", on_press: session.switch_network } }
                    }
                }
                if let (Some(id), Some(items)) = (setup, steps.filter(|_| !complete)) {
                    steps::FirstSteps { items, on_close: move |_| {
                        steps::remember(id, true);
                        closed.set(true);
                    } }
                } else {
                    {readings(&facts, home, session.network, &access, live.visible())}
                }
                if !facts.complete {
                    Waiting { what: "your network" }
                }
            }
        }
    }
}

fn need_actions(needs: &[Need]) -> Vec<Action> {
    // When names are unavailable, offer the oldest unanswered ticket once.
    // The full list of individual tickets remains on Home and in the Inbox.
    let mut replies = std::collections::BTreeSet::new();
    needs
        .iter()
        .filter(|need| need.icon != Glyph::Bell || replies.insert(&need.command))
        .map(|need| {
            Action::link(
                &need.command,
                format!("needs you {} {}", need.button, need.title),
                need.icon,
                &need.href,
            )
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Inspection {
    Capacity,
    Player,
}

/// Keep the detailed inspectors available from search without loading every
/// server or a player's session history when someone visits Home.
#[component]
fn HomeTools() -> Element {
    let session = use_context::<Session>();
    let catalog = session.catalog.read();
    let has = |op| insights::offers(&catalog, op);
    let servers = has("group.list")
        && has("instance.list")
        && (session.network.is_some() || has("network.list"));
    let players = session.network.is_some() && has("player.lookup") && has("player.sessions");
    let mut active = use_signal(|| None::<Inspection>);
    let capacity = use_callback(move |()| active.set(Some(Inspection::Capacity)));
    let lookup = use_callback(move |()| active.set(Some(Inspection::Player)));
    let mut tools = vec![];
    if servers {
        tools.push(Action::callback(
            "See how full the machine is",
            "check server capacity running copies groups",
            Glyph::Servers,
            capacity,
        ));
    }
    if players {
        tools.push(Action::callback(
            "Find a player",
            "look up a player session last visit player name",
            Glyph::Players,
            lookup,
        ));
    }
    actions::use_actions(tools);
    rsx! {
        if servers && active() == Some(Inspection::Capacity) {
            Sheet { id: "home-capacity", title: "Server capacity", on_dismiss: move |_| active.set(None),
                crate::control::ServerGroups {}
            }
        } else if players && active() == Some(Inspection::Player) {
            Sheet { id: "home-session", title: "Player session", on_dismiss: move |_| active.set(None),
                crate::player::PlayerLookup {
                    client: session.client, paused: session.live.read().paused.is_some(), on_expired: session.expired,
                }
            }
        }
    }
}

fn heading(facts: &Facts, home: &Home, setup: bool) -> Element {
    let title = if setup {
        "Set up your network".into()
    } else if !facts.complete && home.needs.is_empty() {
        "Checking your network".into()
    } else {
        home.title()
    };
    rsx! { PageHead { title } }
}

fn readings(
    facts: &Facts,
    home: Home,
    network: Option<NetworkId>,
    access: &Access,
    snapshot: &Snapshot,
) -> Element {
    let figures = figures(facts, &home, network);
    rsx! {
        if !home.needs.is_empty() { Needs { items: home.needs } }
        {figures}
        if !home.open.is_empty() { OpenPlaces { items: home.open } }
        else if network.is_some() && facts.complete && home.servers == Some(0) && access.actions.contains("group.create") {
            div { Button { label: "Add servers", shell_link: true,
                href: Route::groups(network).to_string() } }
        }
        {latest(facts, snapshot)}
    }
}

fn online(facts: &Facts) -> Option<u64> {
    facts
        .activity
        .as_ref()
        .map(|a| a.online)
        .or_else(|| facts.directory.as_ref().map(|d| d.total))
}

fn figures(facts: &Facts, home: &Home, network: Option<NetworkId>) -> Element {
    let activity = facts.activity.as_ref();
    let online = online(facts);
    let today = activity
        .and_then(|a| a.unique.last())
        .map(|day| day.estimated);
    if online.is_none() && home.games.is_none() && today.is_none() {
        return rsx! {};
    }
    // A partial first bucket can make seven samples out of barely five hours.
    // Use the time covered as well as the number of real readings.
    let trend: Vec<f64> = activity
        .filter(|a| {
            a.players.len() >= 6
                && a.players
                    .windows(2)
                    .any(|pair| pair[0].peak != pair[1].peak)
                && a.coverage
                    .as_of
                    .duration_since(a.coverage.from)
                    .is_some_and(|span| span.as_secs() >= 6 * 3600)
        })
        .into_iter()
        .flat_map(|a| &a.players)
        .map(|p| p.peak as f64)
        .collect();
    let has_trend = !trend.is_empty();
    rsx! {
        div { class: "home-figures",
            if let Some(players) = online {
                FigureLink { route: Route::players(network), title: "Players",
                    Figure { value: format_number(players), label: if players == 1 { "player online" } else { "players online" } }
                }
            }
            if let Some(games) = home.games {
                FigureLink { route: Route::games(network, None), title: "Games",
                    Figure { value: format_number(games), label: if games == 1 { "game open" } else { "games open" } }
                }
            }
            if let Some(players) = today {
                FigureLink { route: Route::insights(network), title: "Trends",
                    Figure { value: format_number(players), label: if players == 1 { "player today" } else { "players today" }, trend }
                    span { class: "ui-sr-only", "Estimated since midnight UTC" }
                    if has_trend {
                        span { class: "ui-page-detail", title: "Hourly peaks in online players", "last 24 hours" }
                    }
                }
            }
        }
    }
}

#[component]
fn FigureLink(route: Route, title: &'static str, children: Element) -> Element {
    let navigation = try_consume_context::<ShellNavigation>();
    rsx! {
        a { class: "ui-page-link", title, href: route.to_string(),
            onclick: move |event| {
                if let Some(ShellNavigation(go)) = navigation
                    && event.default_action_enabled() && event.modifiers().is_empty()
                    && event.trigger_button() == Some(dioxus_elements::input_data::MouseButton::Primary)
                {
                    event.prevent_default();
                    go.call(route.to_string());
                }
            },
            {children}
            span { class: "ui-sr-only", " {title}" }
        }
    }
}

#[component]
fn Needs(items: Vec<Need>) -> Element {
    // When the headline already names the only fault, the row can go
    // straight to its effect and the action that resolves it.
    let in_heading = matches!(items.as_slice(), [item] if item.names_fault());
    rsx! {
        section { class: "home-needs", aria_label: "Needs you",
            for (index, item) in items.into_iter().enumerate() {
                div { class: "ui-page-row", key: "{index}/{item.href}",
                    Icon { glyph: item.icon, size: 18 }
                    div { class: "ui-row-text",
                        if let Some(excerpt) = &item.excerpt {
                            span { class: "home-excerpt", strong { "{item.title}: " } "{excerpt}" }
                        } else if in_heading {
                            span { "{item.detail}" }
                        } else {
                            strong { "{item.title}" }
                        }
                        if !in_heading && !item.detail.is_empty() {
                            span { class: "ui-page-detail home-reason", title: item.detail.clone(), "{item.detail}" }
                        }
                        if let Some(since) = item.since {
                            span { class: "ui-page-detail", Ago { at: since.to_string() } }
                        }
                    }
                    Button { label: item.button, shell_link: true, href: item.href }
                }
            }
        }
    }
}

fn latest(facts: &Facts, snapshot: &Snapshot) -> Element {
    if facts.can_audit {
        return changes::latest(
            facts.changes.as_ref(),
            facts.accounts.as_deref().unwrap_or_default(),
        );
    }
    let items = snapshot.events.iter().rev().filter_map(|(cursor, name)| {
        Some((changes::action(name), *snapshot.occurred.get(cursor)?))
    });
    let mut items = items.peekable();
    if items.peek().is_none() {
        return rsx! {};
    }
    rsx! {
        details { class: "ui-page-details",
            summary { "Recent changes" }
            for (action, at) in items {
                div { class: "home-change", span { "Someone {action}" } Ago { at: at.to_string() } }
            }
        }
    }
}
