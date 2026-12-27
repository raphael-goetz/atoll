//! Shared authenticated shell, scope switcher and route-owned work.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    ASSISTANT_NAME, AlertTone, AppShell, Banner, Button, ButtonVariant, Command, CommandIntent,
    Destination, Glyph, NavGroup, Notification, NotificationCenter, ReadState, Scope, ShellAction,
    ShellNavigation, WriteState,
};
use dioxus::prelude::*;

pub(super) use crate::networks::Network;
use crate::{
    Palette, Route, auth, console, control,
    live::{self, Live, Watch},
    networks,
};

/// Home fills this network-local signal once the public address is known.
/// A session or network change discards it with the rest of the workspace.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct JoinAddress(pub Option<String>);

#[derive(Clone, Copy)]
pub(super) struct Session {
    pub client: Signal<Client>,
    pub catalog: Signal<Vec<OperationDescriptor>>,
    pub network: Option<NetworkId>,
    pub networks: Signal<ReadState<Vec<Network>>>,
    pub reload_networks: UseFuture,
    pub groups: Signal<control::Groups>,
    pub switch_network: EventHandler<()>,
    pub live: Signal<Live>,
    pub refresh: UseFuture,
    pub expired: EventHandler<()>,
    pub retry: EventHandler<()>,
    pub signing_out: Signal<WriteState>,
}

impl Session {
    pub(super) fn scope(self) -> Scope {
        // Keep the exact network ID in a plan even if a display name changes.
        #[cfg(target_arch = "wasm32")]
        let environment = web_sys::window()
            .and_then(|w| w.location().host().ok())
            .unwrap_or_else(|| "Current host".into());
        #[cfg(not(target_arch = "wasm32"))]
        let environment = "Current host".into();
        Scope {
            network: self
                .network
                .map_or_else(|| "This installation".into(), |id| id.to_string()),
            environment,
            target: String::new(),
        }
    }

    pub(super) fn connected(self) -> bool {
        self.live.read().connection(&[]).is_connected()
            && !matches!(*self.signing_out.read(), WriteState::Pending { .. })
    }
}

/// Tern needs a network in scope and a session that may call
/// `assistant.status`, which `assistant.use` grants. Discovery already hides
/// operations a session may not call, so absence means no button.
pub(crate) fn assistant_available(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
) -> bool {
    network.is_some() && catalog.iter().any(|op| op.name == "assistant.status")
}

fn destinations(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
) -> (Vec<NavGroup>, Vec<Command>) {
    let mut links = vec![
        Destination {
            name: "Overview".into(),
            href: Route::overview(network).to_string(),
            icon: Glyph::Overview,
            count: None,
        },
        Destination {
            name: "Operations".into(),
            href: Route::operations(network, String::new()).to_string(),
            icon: Glyph::Terminal,
            count: None,
        },
    ];
    if network.is_some() && catalog.iter().any(|op| op.name == "group.list") {
        links.insert(
            1,
            Destination {
                name: "Server groups".into(),
                href: Route::groups(network).to_string(),
                icon: Glyph::Servers,
                count: None,
            },
        );
    }
    if network.is_some() && crate::insights::available(catalog) {
        links.insert(
            1,
            Destination {
                name: "Insights".into(),
                href: Route::insights(network).to_string(),
                icon: Glyph::Activity,
                count: None,
            },
        );
    }
    if network.is_some() && crate::queues::available(catalog) {
        links.insert(
            links.len() - 1,
            Destination {
                name: "Queues and matches".into(),
                href: Route::queues(network).to_string(),
                icon: Glyph::Clock,
                count: None,
            },
        );
    }
    if network.is_some() && crate::staff::directory_available(catalog) {
        links.insert(
            links.len() - 1,
            Destination {
                name: "Live players".into(),
                href: Route::players(network).to_string(),
                icon: Glyph::Players,
                count: None,
            },
        );
    }
    if network.is_some() && crate::staff::chat_available(catalog) {
        links.insert(
            links.len() - 1,
            Destination {
                name: "Chat".into(),
                href: Route::chat(network).to_string(),
                icon: Glyph::Chat,
                count: None,
            },
        );
    }
    if network.is_some() && crate::games::available(catalog) {
        links.push(Destination {
            name: "Games".into(),
            href: Route::games(network, None).to_string(),
            icon: Glyph::Play,
            count: None,
        });
    }
    crate::support::navigation(network, catalog, &mut links);
    if catalog.iter().any(|op| op.name == "kraken.schema.list") {
        links.push(Destination {
            name: "Kraken CMS".into(),
            href: Route::kraken(network).to_string(),
            icon: Glyph::Files,
            count: None,
        });
    }
    if catalog.iter().any(|op| op.name == "map.list") {
        links.push(Destination {
            name: "Maps".into(),
            href: Route::maps(network).to_string(),
            icon: Glyph::Map,
            count: None,
        });
    }
    crate::assistant::settings::navigation(network, catalog, &mut links);
    crate::integrations::navigation(network, catalog, &mut links);
    if network.is_none() && crate::retention::available(catalog) {
        links.push(Destination {
            name: "Data retention".into(),
            href: crate::retention::route().to_string(),
            icon: Glyph::Settings,
            count: None,
        });
    }
    let mut commands: Vec<_> = links
        .iter()
        .map(|link| Command {
            id: format!("page-{}", link.name.to_lowercase().replace(' ', "-")),
            label: link.name.clone(),
            icon: link.icon,
            group: "Network".into(),
            context: "Open page".into(),
            shortcut: None,
            intent: CommandIntent::Navigate(link.href.clone()),
        })
        .collect();
    commands.extend(
        catalog
            .iter()
            .filter(|op| console::available(op))
            .map(|op| Command {
                id: op.name.clone(),
                label: op.name.clone(),
                icon: Glyph::Terminal,
                group: "Operations".into(),
                context: op.summary.clone(),
                shortcut: None,
                intent: CommandIntent::Navigate(
                    Route::operations(network, op.name.clone()).to_string(),
                ),
            }),
    );
    (
        vec![NavGroup {
            name: "Network".into(),
            id: "network".into(),
            links,
        }],
        commands,
    )
}

// Subscriptions carry an ordered commit cursor, not a wall-clock event time.
// Always derive the bell from the same paused, permission-filtered window as
// the overview. The owner remembers only acknowledged cursors in this scope.
fn notifications(snapshot: &live::Snapshot, read: &BTreeSet<u64>) -> Vec<Notification> {
    snapshot
        .events
        .iter()
        .rev()
        .map(|(cursor, name)| Notification {
            id: cursor.to_string(),
            day: "Committed changes".into(),
            time: format!("Cursor {cursor}"),
            summary: name.clone(),
            unread: !read.contains(cursor),
        })
        .collect()
}

#[component]
pub(super) fn Workspace(
    client: Signal<Client>,
    installation: Signal<Client>,
    network: Option<NetworkId>,
    catalog: Signal<Vec<OperationDescriptor>>,
    on_expired: EventHandler<()>,
) -> Element {
    use_context_provider(|| Signal::new(JoinAddress::default()));
    let mut switcher = use_signal(|| false);
    let mut assistant = use_signal(|| false);
    let mut signing_out = use_signal(WriteState::default);
    let mut attempts = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut live = use_signal(Live::default);
    let mut read = use_signal(BTreeSet::new);
    let route = use_route::<Route>();
    let overview = matches!(route, Route::Overview { .. });
    let mut refresh = live::use_refresh(client, catalog, live, on_expired, overview);
    let (networks, mut reload_networks) =
        networks::use_directory(installation, catalog, network.map(|_| client), on_expired);
    let groups = use_signal(control::Groups::default);
    crate::insights::use_filters();
    let switch_network = use_callback(move |()| switcher.set(true));
    let retry = use_callback(move |_| {
        live.write().reconnect();
        generation += 1;
        refresh.restart();
        reload_networks.restart();
    });
    let session = use_context_provider(|| Session {
        client,
        network,
        networks,
        reload_networks,
        groups,
        switch_network,
        catalog,
        live,
        refresh,
        expired: on_expired,
        retry,
        signing_out,
    });
    let nav = use_navigator();
    let guard = crate::kraken::use_guard();
    let navigate = use_callback(move |path: String| {
        if let Ok(route) = path.parse::<Route>() {
            guard.open(route);
        }
    });
    use_context_provider(|| ShellNavigation(navigate));
    let (title, current) = match &route {
        Route::Overview { .. } => ("Network overview", Route::overview(network)),
        Route::Insights { .. } => ("Insights", Route::insights(network)),
        Route::Queues { .. } => ("Queues and matches", Route::queues(network)),
        Route::Games { .. } | Route::Game { .. } => ("Games", Route::games(network, None)),
        Route::Reports { .. } => ("Reports", route.clone()),
        Route::Machines { .. } => ("Machines", route.clone()),
        Route::Settings { .. } => ("Settings", route.clone()),
        Route::AppearanceSettings { .. } => ("Appearance", route.clone()),
        Route::TeamSettings { .. } => ("Team and rights", route.clone()),
        Route::NetworkSettings { .. } => ("Networks", route.clone()),
        Route::Players { .. } => ("Live players", Route::players(network)),
        Route::Chat { .. } => ("Chat", Route::chat(network)),
        Route::Support { .. } | Route::PlayerStats { .. } => {
            (crate::support::title(&route), route.clone())
        }
        Route::Maps { .. } | Route::MapViewer { .. } => ("Maps", Route::maps(network)),
        Route::Kraken { .. } => ("Kraken CMS", Route::kraken(network)),
        Route::TernSettings { .. } => ("Tern settings", crate::assistant::settings::route(network)),
        Route::IntegrationSettings { .. } => ("Integrations", crate::integrations::route(network)),
        Route::RetentionSettings { .. } => ("Data retention", crate::retention::route()),
        Route::Groups { .. } | Route::Group { .. } | Route::Instance { .. } => {
            ("Server groups", Route::groups(network))
        }
        _ => (
            "Operations console",
            Route::operations(network, String::new()),
        ),
    };
    let topics = if overview {
        live::topics(&catalog.read())
    } else {
        Vec::new()
    };
    let mut scope = session.scope();
    if let Route::Kraken { environment, .. } = &route {
        scope.environment =
            crate::kraken::environment_label(environment.as_deref().unwrap_or("dev"));
    }
    scope.network = networks::label(network, &networks.read());
    let connection = live.read().connection(&topics);
    let throttled = live.read().throttled;
    let registry = crate::actions::use_registry();
    let (groups, pages) = destinations(network, &catalog.read());
    let mut commands = registry.commands();
    commands.extend(pages);
    let items = notifications(live.read().visible(), &read.read());
    let editor = !matches!(
        route,
        Route::Overview { .. }
            | Route::Insights { .. }
            | Route::Maps { .. }
            | Route::Queues { .. }
            | Route::Games { .. }
            | Route::Players { .. }
            | Route::Chat { .. }
            | Route::Support { .. }
            | Route::PlayerStats { .. }
            | Route::TernSettings { .. }
            | Route::IntegrationSettings { .. }
            | Route::RetentionSettings { .. }
            | Route::Groups { .. }
            | Route::Group { .. }
    );
    let ancestors = vec![Destination {
        name: "Studio".into(),
        href: Route::overview(network).to_string(),
        icon: Glyph::Overview,
        count: None,
    }];
    let descriptions = BTreeMap::from([(
        Route::kraken(network).to_string(),
        "Schemas, entries and releases".into(),
    )]);
    let busy = matches!(signing_out(), WriteState::Pending { .. });
    let sign_out = move |_| {
        if matches!(*signing_out.peek(), WriteState::Pending { .. }) {
            return;
        }
        let request_id = attempts() + 1;
        attempts.set(request_id);
        signing_out.set(WriteState::Pending { request_id });
        spawn(async move {
            let result = auth::exchange(&client(), "auth.logout", serde_json::json!({})).await;
            if signing_out() != (WriteState::Pending { request_id }) {
                return;
            }
            match result {
                Err(error) if error.code != ErrorCode::Unauthorized => {
                    signing_out.set(WriteState::Failed {
                        message:
                            "Sign-out could not be confirmed. Check your connection and try again."
                                .into(),
                    })
                }
                _ => {
                    signing_out.set(WriteState::Succeeded);
                    on_expired.call(());
                    nav.replace(Route::overview(None));
                }
            }
        });
    };
    rsx! {
        for name in topics.into_iter().filter(|_| !throttled) {
            Watch { key: "{generation}-{name}", operation: name.clone(), client, live, on_expired,
                on_forbidden: move |_| refresh.restart() }
        }
        AppShell {
            title, route: current.to_string(), scope, connection, groups, commands, ancestors, descriptions, editor,
            on_command: move |intent| {
                match intent {
                    CommandIntent::Navigate(path) => navigate.call(path),
                    CommandIntent::Action { owner, index, name } => registry.dispatch(owner, index, &name),
                    CommandIntent::Review(_) => {}
                }
            },
            on_action: move |action| {
                if action == ShellAction::SwitchNetwork && !busy { switch_network.call(()); }
                if action == ShellAction::Assistant { assistant.toggle(); }
            },
            actions: rsx! { Palette {} },
            tools: rsx! {
                if assistant_available(network, &catalog.read()) {
                    Button { id: "studio-assistant-open", label: ASSISTANT_NAME, variant: ButtonVariant::Quiet,
                        icon: Glyph::Assistant, on_press: move |_| assistant.toggle() }
                }
                NotificationCenter { id: "studio-notifications", compact: true, items,
                    empty_guidance: "Changes you follow on the overview will appear here.",
                    on_mark_all_read: move |_| read.set(live.peek().visible().events.keys().copied().collect())
                }
                Button { label: "Sign out", variant: ButtonVariant::Ghost, on_press: sign_out,
                    pending: busy.then(|| "Signing out".to_string()) }
                if let WriteState::Failed {message} = signing_out() {
                    div { class: "studio-sheet-feedback",
                        Banner { tone: AlertTone::Danger, title: "Sign-out failed", body: message }
                    }
                }
            },
            if let WriteState::Failed {message} = signing_out() {
                Banner { tone: AlertTone::Danger, title: "Sign-out failed", body: message }
            }
            if throttled {
                Banner { tone: AlertTone::Warning, title: "The API limit was reached.",
                    body: "Close unused Studio tabs. Updates will retry automatically." }
            }
            Outlet::<Route> {}
        }
        if assistant() && network.is_some() {
            crate::assistant::AssistantDrawer { client, on_dismiss: move |_| assistant.set(false) }
        }
        if switcher() {
            networks::Picker { network, on_dismiss: move |_| switcher.set(false), on_select: move |id| {
                switcher.set(false);
                if id != network { guard.open(route.with_network(id)); }
            } }
        }
    }
}

#[component]
pub(super) fn OperationsScreen(selected: String) -> Element {
    let mut session = use_context::<Session>();
    let scope = session.scope();
    let nav = use_navigator();
    rsx! {
        console::Console {
            catalog: session.catalog, client: session.client, network: scope.network,
            environment: scope.environment, scoped: session.network.is_some(),
            connected: session.connected(), selected,
            on_select: move |name| { nav.push(Route::operations(session.network, name)); },
            on_expired: session.expired, on_applied: move |_| {
                session.refresh.restart();
                session.reload_networks.restart();
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tern_needs_a_network_and_the_assistant_operation() {
        let op = |name: &str| -> OperationDescriptor {
            serde_json::from_value(serde_json::json!({
                "name": name, "version": 1, "summary": "", "description": "",
                "capability": "assistant.use", "risk": "read", "idempotent": true,
                "supports_plan": false, "input_schema": {}, "output_schema": {}
            }))
            .unwrap()
        };
        let network = Some(NetworkId::generate());
        assert!(assistant_available(network, &[op("assistant.status")]));
        assert!(!assistant_available(None, &[op("assistant.status")]));
        assert!(!assistant_available(network, &[op("group.list")]));
    }

    #[test]
    fn bell_tracks_the_visible_window_and_does_not_acknowledge_late_events() {
        let mut frame = live::Snapshot::default();
        frame.events.insert(8, "group.scale".into());
        let read = BTreeSet::from([8]);
        frame.events.insert(6, "role.create".into());
        let items = notifications(&frame, &read);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].summary, "group.scale");
        assert!(!items[0].unread);
        assert_eq!(items[1].time, "Cursor 6");
        assert!(items[1].unread);
        frame.events.remove(&8);
        assert_eq!(notifications(&frame, &read), items[1..]);
    }
}
