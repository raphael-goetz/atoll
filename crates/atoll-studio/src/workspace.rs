//! Shared authenticated shell, scope switcher and route-owned work.

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    AppShell, Button, Command, CommandIntent, Destination, Glyph, NavGroup, ReadState, Scope,
    ShellAction, ShellNavigation, WriteState,
};
use dioxus::prelude::*;

pub(super) use crate::networks::Network;
use crate::{
    Palette, Route, auth, console, control,
    live::{self, Live, Watch},
    networks,
};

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
    fn scope(self) -> Scope {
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
    let mut commands: Vec<_> = links
        .iter()
        .map(|link| Command {
            id: link.name.clone(),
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

#[component]
pub(super) fn Workspace(
    client: Signal<Client>,
    installation: Signal<Client>,
    network: Option<NetworkId>,
    catalog: Signal<Vec<OperationDescriptor>>,
    on_expired: EventHandler<()>,
) -> Element {
    let mut switcher = use_signal(|| false);
    let mut signing_out = use_signal(WriteState::default);
    let mut attempts = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut live = use_signal(Live::default);
    let route = use_route::<Route>();
    let overview = matches!(route, Route::Overview { .. });
    let mut refresh = live::use_refresh(client, catalog, live, on_expired, overview);
    let (networks, mut reload_networks) =
        networks::use_directory(installation, catalog, network.map(|_| client), on_expired);
    let groups = use_signal(control::Groups::default);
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
        Route::Maps { .. } | Route::MapViewer { .. } => ("Maps", Route::maps(network)),
        Route::Kraken { .. } => ("Kraken CMS", Route::kraken(network)),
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
            crate::kraken::environment_label(environment.as_deref().unwrap_or("dev")).into();
    }
    scope.network = networks::label(network, &networks.read());
    let connection = live.read().connection(&topics);
    let throttled = live.read().throttled;
    let (groups, commands) = destinations(network, &catalog.read());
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
            title, route: current.to_string(), scope, connection, groups, commands,
            on_command: move |intent| {
                if let CommandIntent::Navigate(path) = intent { navigate.call(path); }
            },
            on_action: move |action| {
                if action == ShellAction::SwitchNetwork && !busy { switch_network.call(()); }
            },
            tools: rsx! {
                Palette {}
                Button { label: "Sign out", on_press: sign_out, pending: busy.then(|| "Signing out".to_string()) }
            },
            if let WriteState::Failed {message} = signing_out() {
                p { class: "ui-field-error", role: "alert", "{message}" }
            }
            if throttled {
                p { role: "status", "The API limit was reached. Close unused Studio tabs. Updates will retry automatically." }
            }
            Outlet::<Route> {}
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
