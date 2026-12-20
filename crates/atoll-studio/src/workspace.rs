//! Shared authenticated shell, scope switcher and route-owned work.

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    AppShell, Button, ButtonVariant, Command, CommandIntent, Destination, Glyph, Modal, ModalKind,
    NavGroup, Scope, ShellAction, ShellNavigation, TextField, WriteState,
};
use dioxus::prelude::*;

use crate::{
    Palette, Route, auth, console,
    live::{self, Live, Watch},
};

#[derive(Clone, Copy)]
pub(super) struct Session {
    pub client: Signal<Client>,
    pub catalog: Signal<Vec<OperationDescriptor>>,
    pub network: Option<NetworkId>,
    pub live: Signal<Live>,
    pub refresh: UseFuture,
    pub expired: EventHandler<()>,
    pub retry: EventHandler<()>,
    pub signing_out: Signal<WriteState>,
}

impl Session {
    fn scope(self) -> Scope {
        // The v1 API selects an installation by origin. It has no deployment
        // environment picker or network directory.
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
        self.live
            .read()
            .connection(&live::topics(&self.catalog.read()))
            .is_connected()
            && !matches!(*self.signing_out.read(), WriteState::Pending { .. })
    }
}

fn destinations(
    network: Option<NetworkId>,
    catalog: &[OperationDescriptor],
) -> (Vec<NavGroup>, Vec<Command>) {
    let links = vec![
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
    network: Option<NetworkId>,
    catalog: Signal<Vec<OperationDescriptor>>,
    on_expired: EventHandler<()>,
) -> Element {
    let mut switcher = use_signal(|| false);
    let mut signing_out = use_signal(WriteState::default);
    let mut attempts = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut live = use_signal(Live::default);
    let mut refresh = live::use_refresh(client, catalog, live, on_expired);
    let retry = use_callback(move |_| {
        live.write().reconnect();
        generation += 1;
        refresh.restart();
    });
    let session = use_context_provider(|| Session {
        client,
        network,
        catalog,
        live,
        refresh,
        expired: on_expired,
        retry,
        signing_out,
    });
    let nav = use_navigator();
    let navigate = use_callback(move |path: String| {
        if let Ok(route) = path.parse::<Route>() {
            nav.push(route);
        }
    });
    use_context_provider(|| ShellNavigation(navigate));
    let route = use_route::<Route>();
    let (title, current) = match route {
        Route::Overview { .. } => ("Network overview", Route::overview(network)),
        _ => (
            "Operations console",
            Route::operations(network, String::new()),
        ),
    };
    let topics = live::topics(&catalog.read());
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
            title, route: current.to_string(), scope: session.scope(), connection, groups, commands,
            on_command: move |intent| {
                if let CommandIntent::Navigate(path) = intent { navigate.call(path); }
            },
            on_action: move |action| {
                if action == ShellAction::SwitchNetwork && !busy { switcher.set(true); }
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
            NetworkPicker { network, on_dismiss: move |_| switcher.set(false), on_select: move |id| {
                switcher.set(false);
                nav.push(Route::overview(id));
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
            on_expired: session.expired, on_applied: move |_| session.refresh.restart(),
        }
    }
}

#[component]
fn NetworkPicker(
    network: Option<NetworkId>,
    on_dismiss: EventHandler<()>,
    on_select: EventHandler<Option<NetworkId>>,
) -> Element {
    let mut value = use_signal(|| network.map(|id| id.to_string()).unwrap_or_default());
    let mut error = use_signal(|| None::<String>);
    let mut select = move |_| match value.peek().trim().parse::<NetworkId>() {
        Ok(id) => on_select.call(Some(id)),
        Err(_) => error.set(Some(
            "Enter a network ID starting with net_ and 26 uppercase ULID characters.".into(),
        )),
    };
    rsx! {
        Modal { title: "Switch network", id: "network-picker", kind: ModalKind::Form, on_dismiss,
            actions: rsx! {
                Button { label: "This installation", on_press: move |_| on_select.call(None) }
                Button { label: "Open network", variant: ButtonVariant::Primary, on_press: select }
            },
            form { class: "ui-stack", method: "post", onsubmit: move |event| { event.prevent_default(); select(()); },
                TextField { label: "Network ID", id: "network-id", value: value(), required: true,
                    on_edit: move |text| { value.set(text); error.set(None); }, error: error(),
                    hint: "Use an ID from your operator. Network discovery is unavailable." }
                p { "Switching reloads permissions and clears the current operation and its review." }
            }
        }
    }
}
