//! Home shows the state of this network and the next actions the operator can take.

mod about;
mod changes;
mod data;
mod model;
mod places;
mod steps;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::Timestamp;
use atoll_ui::{
    Button, ButtonVariant, Icon, ReadState, format_number, format_quantity,
    page::{Ago, Figure, PageHead, PageTab, PageTabs, Trouble, Waiting},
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
pub(crate) use about::{duration, reading};
use data::{Access, Facts};
use model::{Home, Need};
use places::OpenPlaces;

#[component]
pub(super) fn HomeTabs(trends: bool) -> Element {
    let Session {
        network, catalog, ..
    } = use_context::<Session>();
    if network.is_none() || !insights::available(&catalog.read()) {
        return rsx! {};
    }
    let now = Route::overview(network).to_string();
    let history = Route::insights(network).to_string();
    rsx! {
        PageTabs {
            label: "Home", current: if trends { history.clone() } else { now.clone() },
            tabs: vec![
                PageTab { label: "Now".into(), href: now, waiting: 0 },
                PageTab { label: "Trends".into(), href: history, waiting: 0 },
            ],
        }
    }
}

#[component]
pub(super) fn OverviewScreen() -> Element {
    let session = use_context::<Session>();
    // Losing a grant also drops its cached readings and outstanding requests.
    let access = Access::new(&session.catalog.read());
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
            loop {
                let show_steps = !*closed.peek();
                if data::refresh(session, installation.clone(), &access, facts, show_steps)
                    .await
                    .is_err()
                {
                    session.expired.call(());
                    return;
                }
                live::wait(20_000).await;
            }
        }
    });
    let facts = facts.read();
    let live = session.live.read();
    let join = live.join.as_ref();
    let home = Home::new(&facts, &access, session.network, join, Timestamp::now());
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
    actions::use_actions(
        home.needs
            .iter()
            .map(|need| {
                Action::link(
                    format!("{} · {}", need.button, need.title),
                    "needs you",
                    need.icon,
                    &need.href,
                )
            })
            .collect(),
    );

    let local = join.is_some_and(|j| j.local_only && j.address.is_some());
    let title = if steps.is_some() && !complete {
        "Set up your network".into()
    } else if !facts.complete && home.needs.is_empty() {
        "Checking your network".into()
    } else {
        home.title()
    };
    let mut summary = vec![];
    if let Some(count) = home.servers {
        summary.push(format_quantity(count, "server", "servers"));
    }
    if local {
        summary.push("Only from this computer".into());
    }
    let summary = summary.join(" · ");
    let summary = (!summary.is_empty()).then(|| rsx! { "{summary}" });
    let choose = session.network.is_none();
    let create = matches!(&*session.networks.read(), ReadState::Empty)
        && session
            .catalog
            .read()
            .iter()
            .any(|op| op.name == "network.create");
    rsx! {
        section { class: "studio-home", aria_label: "Network overview",
            PageHead { title, summary }
            HomeTabs { trends: false }
            div { class: "home-sections",
                if choose {
                    if create {
                        section {
                            h2 { "No networks yet" }
                            p { "Create a network to start your first lobby." }
                            Button { label: "Create a network", shell_link: true,
                                href: Route::NetworkSettings { network: None }.to_string() }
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
                    {figures(&facts, &home)}
                    if !home.needs.is_empty() { Needs { items: home.needs } }
                    if !home.open.is_empty() { OpenPlaces { items: home.open } }
                    else if !choose && facts.complete && home.servers == Some(0) && access.actions.contains("group.create") {
                        div { Button { label: "Add servers", shell_link: true,
                            href: Route::groups(session.network).to_string() } }
                    }
                    {latest(&facts, live.visible())}
                }
                if !facts.complete {
                    Waiting { what: "your network" }
                }
                if !facts.failures.is_empty() {
                    Trouble {
                        title: "Some information is missing",
                        body: format!("Couldn’t load {}.", facts.failures.iter().copied().collect::<Vec<_>>().join(", ")),
                        on_retry: move |_| refresh.restart(),
                    }
                }
            }
        }
    }
}

fn figures(facts: &Facts, home: &Home) -> Element {
    let activity = facts.activity.as_ref();
    let online = activity
        .map(|a| a.online)
        .or_else(|| facts.directory.as_ref().map(|d| d.total));
    let today = activity
        .and_then(|a| a.unique.last())
        .map(|day| day.estimated);
    if online.is_none() && home.games.is_none() && today.is_none() {
        return rsx! {};
    }
    let trend: Vec<f64> = activity
        .into_iter()
        .flat_map(|a| &a.players)
        .map(|p| p.peak as f64)
        .collect();
    rsx! {
        div { class: "home-figures",
            if let Some(players) = online {
                div { title: "Online now and hourly peaks over the last 24 hours",
                    Figure { value: format_number(players), label: if players == 1 { "player online" } else { "players online" }, trend }
                }
            }
            if let Some(games) = home.games {
                Figure { value: format_number(games), label: if games == 1 { "game open" } else { "games open" } }
            }
            if let Some(players) = today {
                div { title: "Estimated number of different players since midnight UTC",
                    Figure { value: format_number(players), label: if players == 1 { "player today" } else { "players today" } }
                    span { class: "ui-sr-only", "Estimated since midnight UTC" }
                }
            }
        }
    }
}

#[component]
fn Needs(items: Vec<Need>) -> Element {
    rsx! {
        section { class: "home-needs",
            h2 { "Needs you" }
            for (index, item) in items.into_iter().enumerate() {
                div { class: "ui-page-row", key: "{index}/{item.href}",
                    Icon { glyph: item.icon, size: 18 }
                    div { class: "ui-row-text",
                        strong { "{item.title}" }
                        div { class: "ui-page-detail",
                            "{item.detail}"
                            if let Some(since) = item.since { " · " Ago { at: since.to_string() } }
                        }
                    }
                    Button { label: item.button, shell_link: true, href: item.href }
                }
            }
        }
    }
}

fn latest(facts: &Facts, snapshot: &Snapshot) -> Element {
    let accounts = facts.accounts.as_deref().unwrap_or_default();
    let mut items: Vec<_> = facts
        .changes
        .iter()
        .flatten()
        .map(|change| (change.sentence(accounts), change.timestamp))
        .collect();
    if items.is_empty() {
        items.extend(snapshot.events.iter().rev().filter_map(|(cursor, name)| {
            Some((
                format!("Someone {}", changes::action(name)),
                *snapshot.occurred.get(cursor)?,
            ))
        }));
    }
    if items.is_empty() {
        return rsx! {};
    }
    let audit = facts.changes.is_some();
    rsx! {
        section {
            h2 { "Latest changes" }
            for (action, at) in items.iter().take(5) {
                div { class: "home-change", span { "{action}" } Ago { at: at.to_string() } }
            }
            if audit {
                Button { label: "All changes", variant: ButtonVariant::Quiet, shell_link: true,
                    href: Route::operations(None, "audit.query".into()).to_string() }
            } else if items.len() > 5 {
                details { class: "ui-page-details",
                    summary { "All changes" }
                    for (action, at) in items.iter().skip(5) {
                        div { class: "home-change", span { "{action}" } Ago { at: at.to_string() } }
                    }
                }
            }
        }
    }
}
