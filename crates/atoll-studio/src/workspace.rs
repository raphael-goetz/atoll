//! Shared authenticated shell, scope switcher and route-owned work.

use std::collections::BTreeSet;

mod navigation;
mod search;
mod status;
pub(crate) use search::Lookup;

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor, access::Access};
use atoll_ui::{
    ASSISTANT_NAME, AlertTone, Banner, Button, ButtonVariant, Command, CommandIntent, Destination,
    Glyph, Modal, Popover, ReadState, Scope, Sheet, ShellNavigation, StudioFrame, WriteState,
};
use dioxus::prelude::*;

pub(super) use crate::networks::Network;
use crate::{
    Palette, Route, auth, console, control,
    live::{self, Live, Watch},
    networks,
};

/// One network-scoped answer about the way in. Any part can change while the
/// others stay the same.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct JoinAddress {
    pub address: Option<String>,
    /// The address works only on the machine that runs Atoll.
    pub local_only: bool,
    pub access: Access,
    /// This person may let other computers in.
    pub shares: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Session {
    pub memory: live::memory::Memory,
    pub client: Signal<Client>,
    pub catalog: Signal<Vec<OperationDescriptor>>,
    pub network: Option<NetworkId>,
    pub networks: Signal<ReadState<Vec<Network>>>,
    pub reload_networks: UseFuture,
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

    /// Wait only for initial discovery. A later disconnect or sign-out
    /// always requires a new press, never replay a change after recovery.
    pub(super) async fn ready_to_change(self) -> bool {
        if self.connected() {
            return true;
        }
        if matches!(*self.signing_out.peek(), WriteState::Pending { .. }) {
            return false;
        }
        live::wait_for_first(self.live, live::wait(10_000)).await && self.connected()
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

#[derive(Debug, PartialEq)]
struct Change {
    cursor: u64,
    at: Option<atoll_types::Timestamp>,
    summary: String,
    unread: bool,
}

// Use the same paused, permission-filtered window as Home. Event cursors
// establish order, but only the event itself supplies a time.
fn changes(snapshot: &live::Snapshot, read: &BTreeSet<u64>) -> Vec<Change> {
    snapshot
        .events
        .iter()
        .rev()
        .filter(|(_, name)| crate::overview::lines::listed(name))
        .map(|(cursor, name)| Change {
            cursor: *cursor,
            at: snapshot.occurred.get(cursor).copied(),
            summary: format!("Someone {}", crate::overview::lines::action(name)),
            unread: !read.contains(cursor),
        })
        .collect()
}

#[component]
fn RecentChanges(mut read: Signal<BTreeSet<u64>>, on_dismiss: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let items = changes(session.live.read().visible(), &read.read());
    // Acknowledge only what was on screen when the button was pressed.
    let shown: BTreeSet<_> = items.iter().map(|item| item.cursor).collect();
    rsx! {
        Sheet { id: "studio-changes", title: "Latest changes", on_dismiss,
            if items.is_empty() {
                p { class: "ui-caption", "No changes yet." }
            }
            if items.iter().any(|item| item.unread) {
                Button { label: "Mark all read", variant: ButtonVariant::Quiet,
                    on_press: move |_| read.set(shown.clone()) }
            }
            for item in items {
                div { key: "{item.cursor}", class: "ui-page-row",
                    div { class: "ui-row-text",
                        if item.unread {
                            strong { span { class: "ui-sr-only", "Unread. " } "{item.summary}" }
                        } else { "{item.summary}" }
                        if let Some(at) = item.at {
                            div { class: "ui-page-detail", atoll_ui::page::Ago { at: at.to_string() } }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Workspace(
    client: Signal<Client>,
    installation: Signal<Client>,
    network: Option<NetworkId>,
    catalog: Signal<Vec<OperationDescriptor>>,
    on_expired: EventHandler<()>,
) -> Element {
    let (networks, reload) = networks::use_directory(installation, catalog, on_expired);
    let memory = use_hook(live::memory::Memory::new);
    let access = use_memo(move || memory.scope(&catalog.read()))();
    let revision = memory.revision();
    let route = use_route::<Route>();
    let nav = use_navigator();
    let directory = networks.read();
    let sole = networks::sole(&directory);
    // Retention deliberately runs on the installation client. Its header and
    // outgoing links can still point to the sole network.
    let select = network.is_none() && !matches!(route, Route::RetentionSettings { .. });
    let target = sole.filter(|_| select).map(|id| route.in_network(id));
    use_effect(use_reactive((&target,), move |(target,)| {
        if let Some(target) = target {
            nav.replace(target);
        }
    }));
    if target.is_some() || (select && matches!(*directory, ReadState::Loading)) {
        return rsx! {
            main { class: "studio-entry", atoll_ui::page::Waiting { what: "your network" } }
        };
    }
    rsx! {
        for scope in [access] {
            ScopedWorkspace { key: "{scope}/{revision}", memory, client, network, networks, reload_networks: reload, catalog, on_expired }
        }
    }
}

#[component]
fn ScopedWorkspace(
    memory: live::memory::Memory,
    client: Signal<Client>,
    network: Option<NetworkId>,
    networks: Signal<ReadState<Vec<Network>>>,
    mut reload_networks: UseFuture,
    catalog: Signal<Vec<OperationDescriptor>>,
    on_expired: EventHandler<()>,
) -> Element {
    let address = use_context_provider(|| Signal::new(JoinAddress::default()));
    let readings = crate::overview::Readings::provide();
    crate::games::provide_start();
    let mut switcher = use_signal(|| false);
    // Load Tern on first use, then keep the conversation in this workspace.
    let mut assistant = use_signal(|| None::<bool>);
    let mut signing_out = use_signal(WriteState::default);
    let mut attempts = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut live = use_signal(Live::discovered);
    let read = use_signal(BTreeSet::new);
    let mut changes_open = use_signal(|| false);
    let route = use_route::<Route>();
    let overview = matches!(route, Route::Overview { .. });
    let heartbeat = use_context_provider(|| Signal::new(live::Heartbeat::default()));
    let on_expired = use_callback(move |()| {
        memory.clear();
        on_expired.call(());
    });
    let mut refresh = live::use_refresh(memory, client, catalog, live, on_expired, heartbeat);
    // One focus notification per workspace. Recheck discovery before the
    // heartbeat asks mounted readers to validate their map access again.
    #[cfg(target_arch = "wasm32")]
    {
        use web_sys::wasm_bindgen::{JsCast, closure::Closure};
        let focus = use_hook(move || {
            let window = web_sys::window()?;
            let listener = Closure::<dyn FnMut()>::new(move || refresh.restart());
            window
                .add_event_listener_with_callback("focus", listener.as_ref().unchecked_ref())
                .ok()?;
            Some(std::rc::Rc::new((window, listener)))
        });
        use_drop(move || {
            if let Some(binding) = focus {
                let (window, listener) = binding.as_ref();
                let _ = window.remove_event_listener_with_callback(
                    "focus",
                    listener.as_ref().unchecked_ref(),
                );
            }
        });
    }
    crate::insights::use_filters();
    navigation::use_last_tab(&route);
    let switch_network = use_callback(move |()| switcher.set(true));
    let retry = use_callback(move |_| {
        live.write().reconnect();
        generation += 1;
        refresh.restart();
        reload_networks.restart();
    });
    let session = use_context_provider(|| Session {
        memory,
        client,
        network,
        networks,
        reload_networks,
        switch_network,
        catalog,
        live,
        refresh,
        expired: on_expired,
        retry,
        signing_out,
    });
    let nav = use_navigator();
    let location = router();
    let guard = crate::kraken::use_guard();
    let mut lookup = use_context_provider(|| search::Lookup(Signal::new(None)));
    let navigate = use_callback(move |path: String| {
        if let Ok(route) = path.parse::<Route>() {
            // A search somebody left to keep their edits must not come back.
            if lookup.0.peek().is_some() {
                lookup.0.set(None);
            }
            guard.open(route);
        }
    });
    use_context_provider(|| ShellNavigation(navigate));
    let parts = crate::parts::use_directory(session, heartbeat);
    let directory = parts.data.read();
    let active = directory.value.as_ref();
    let find = use_callback(move |text: String| {
        lookup.0.set(Some(text));
        guard.open(Route::players(network));
    });
    let find_player = use_callback(move |()| find.call(String::new()));
    let title = match &route {
        Route::Overview { .. } => "Network overview",
        Route::Insights { .. } => "Trends",
        Route::Queues { .. } => "Servers",
        Route::Games { .. } | Route::Game { .. } => "Games",
        Route::Reports { .. } => "Inbox",
        Route::Machines { .. } => "Machines",
        Route::Settings { .. } => "Settings",
        Route::AppearanceSettings { .. } => "Appearance",
        Route::JoiningSettings { .. } => "Joining",
        Route::TeamSettings { .. } => "Team",
        Route::PartsSettings { .. } => "Parts",
        Route::PartPage { .. } | Route::RecipeEditor { .. } => active
            .and_then(|index| index.find(&route))
            .map_or("Part", |item| item.title.as_str()),
        Route::NetworkSettings { .. } => "This installation",
        Route::Players { .. } => "Players",
        Route::Chat { .. } => "Chat",
        Route::Support { .. } | Route::PlayerStats { .. } => crate::support::title(&route),
        Route::Maps { .. } | Route::MapViewer { .. } => "Maps",
        Route::Kraken { .. } => "Content",
        Route::TernSettings { .. } => "Tern settings",
        Route::IntegrationSettings { .. } => "Discord and webhooks",
        Route::RetentionSettings { .. } => "Data retention",
        Route::Groups { .. } | Route::Group { .. } | Route::Instance { .. } => "Servers",
        Route::Operations { .. } | Route::Operation { .. } => "Developer console",
        Route::Missing { .. } => "This page doesn’t exist",
    };
    let topics = if overview || changes_open() {
        live::topics(&catalog.read())
    } else {
        Vec::new()
    };
    let failed = live.read().failure_since(&topics);
    let throttled = live.read().throttled;
    let registry = crate::actions::use_registry();
    let details = use_context_provider(|| {
        try_consume_context::<atoll_ui::page::TechnicalDetails>()
            .unwrap_or_else(atoll_ui::page::TechnicalDetails::load)
    });
    let show_details = (details.0)();
    let toggle_details = use_callback(move |()| details.set(!(details.0)()));
    let show_changes = use_callback(move |()| changes_open.set(true));
    let mut actions = search::player_actions(session, find_player);
    actions.extend([
        crate::actions::Action::callback(
            if show_details {
                "Hide technical details"
            } else {
                "Show technical details"
            },
            "show hide technical details identifiers",
            Glyph::Settings,
            toggle_details,
        ),
        crate::actions::Action::callback(
            "Latest changes",
            "recent changes notifications bell events history",
            Glyph::Clock,
            show_changes,
        ),
    ]);
    crate::actions::use_actions(actions);
    crate::actions::provide_feedback();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    crate::games::provide_updates();
    crate::integrations::settings::joining::provide();
    let palette_open = use_signal(|| false);
    let palette_query = use_signal(String::new);
    let (index, search_status) = search::use_index(session, palette_open, palette_query);
    let offered = index.clone();
    let fallback = use_callback(move |text: String| offered.earlier(session, text));
    let waiting = crate::support::use_waiting(session, heartbeat);
    let attention = readings.needs();
    let selected = network.or_else(|| networks::sole(&networks.read()));
    let mut navigation =
        navigation::destinations(selected, &catalog.read(), &route, attention, waiting);
    let part_tabs = network
        .zip(active)
        .map(|(id, index)| navigation.include(index, id, &route));
    let navigation::Navigation {
        links,
        settings,
        current,
        pages,
    } = navigation;
    let commands = if palette_open() {
        let mut pages = navigation::commands(pages, selected, &catalog.read(), &route);
        pages.extend(search::sections(
            selected,
            &catalog.read(),
            readings.backups(),
        ));
        index.commands(session, registry.commands(), pages)
    } else {
        Vec::new()
    };
    let editor = matches!(
        route,
        Route::MapViewer { .. }
            | Route::Operation { .. }
            | Route::Operations { .. }
            | Route::Instance { .. }
    );
    let mut shortcuts = use_signal(|| false);
    let mut changing_password = use_signal(|| false);
    let crate::integrations::settings::InstallationClient(own) = use_context();
    let account = use_context::<Signal<auth::SignedIn>>();
    let handle = account().0;
    // Never guess a letter. Until the name is known, show a person.
    let initial: String = handle
        .as_deref()
        .and_then(|s| s.chars().next())
        .map_or_else(String::new, |c| c.to_uppercase().collect());
    let busy = matches!(signing_out(), WriteState::Pending { .. });
    let mut ask_exit = use_signal(|| false);
    let sign_out = use_callback(move |()| {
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
    });
    rsx! {
        for name in topics.into_iter().filter(|_| !throttled) {
            Watch { key: "{generation}-{name}", operation: name.clone(), client, live, on_expired,
                on_forbidden: move |_| { memory.refused("events"); refresh.restart(); } }
        }
        StudioFrame {
            title, current, location: route.to_string(), links, settings, commands, editor, palette_open, fallback,
            palette_query, search_status,
            home: Route::overview(selected).to_string(), address: address.read().address.clone(), local_only: address.read().local_only,
            door: crate::integrations::settings::door(address.read().access),
            share: address.read().shares.then(|| Route::JoiningSettings { network: selected.map(|id| id.to_string()) }.to_string()),
            network: rsx! { networks::Menu { disabled: busy, expanded: switcher } },
            notice: rsx! { status::ConnectionLine { failed, throttled, heartbeat } },
            on_shortcuts: move |_| shortcuts.set(true),
            on_command: move |intent| {
                match intent {
                    CommandIntent::Navigate(path) => navigate.call(path),
                    CommandIntent::Inspect(key) => {
                        if let Some(address) = search::panel(&location.full_route_string(), network, &key) {
                            // Over the Players pages the panel is a fragment.
                            // Everywhere else it is a page of its own.
                            if address.contains('#') { nav.push(address); } else { navigate.call(address); }
                        }
                    }
                    CommandIntent::Find(text) => find.call(text),
                    CommandIntent::Action { owner, index, name } => registry.dispatch(owner, index, &name),
                    CommandIntent::Review(_) => {}
                }
            },
            tools: rsx! {
                if assistant_available(network, &catalog.read()) {
                    Button { id: "studio-assistant-open", label: ASSISTANT_NAME, variant: ButtonVariant::Quiet,
                        icon: Glyph::Assistant, on_press: move |_| {
                            let open = assistant() != Some(true);
                            assistant.set(Some(open));
                        } }
                }
                Popover { id: "studio-account", label: "Account", title: "Account",
                    icon: initial.is_empty().then_some(Glyph::Person), compact_label: initial,
                    if let Some(handle) = &handle {
                        p { "Signed in as " strong { "{handle}" } }
                        Button { label: "Change password", id: "studio-change-password", variant: ButtonVariant::Quiet,
                            on_press: move |_| changing_password.set(true) }
                    }
                    div { class: "ui-row", "Theme" Palette {} }
                    atoll_ui::Switch { id: "studio-show-technical", label: "Show technical details",
                        checked: show_details, on_toggle: move |value| details.set(value) }
                    Button { label: "Keyboard shortcuts", id: "studio-shortcuts", variant: ButtonVariant::Quiet,
                        on_press: move |_| shortcuts.set(true) }
                    Button { label: "Sign out", variant: ButtonVariant::Ghost,
                        on_press: move |_| {
                            if guard.dirty() { ask_exit.set(true); } else { sign_out.call(()); }
                        },
                        pending: busy.then(|| "Signing out".to_string()) }
                }
            },
            if let WriteState::Failed {message} = signing_out() {
                Banner { tone: AlertTone::Danger, title: "Sign-out failed", body: message }
            }
            {part_tabs}
            Outlet::<Route> {}
        }
        crate::overview::HomeReadings { on_home: overview }
        crate::actions::Receipts {}
        if ask_exit() {
            atoll_ui::AlertDialog { id:"studio-exit", title:"Sign out with unsaved changes?",
                description:"Unsaved edits may be lost. Cancel to keep editing.", action:"Sign out anyway",
                on_cancel:move |_| ask_exit.set(false),
                on_action:move |_| { ask_exit.set(false); sign_out.call(()); } }
        }
        if changes_open() {
            RecentChanges { read, on_dismiss: move |_| changes_open.set(false) }
        }
        if let Some(value) = address.read().address.clone().filter(|s| !s.trim().is_empty()) {
            search::CopyAddress { value }
        }
        if changing_password() {
            crate::passwords::ChangeOwn { client: own, handle: handle.clone(), on_expired,
                on_close: move |_| changing_password.set(false),
                on_done: move |warnings: String| {
                    changing_password.set(false);
                    if let Some(feedback) = feedback {
                        let text = format!("Your password has changed. You are signed out everywhere else. {warnings}");
                        feedback.here(text.trim_end());
                    }
                } }
        }
        if shortcuts() {
            Modal { id: "studio-keys", title: "Keyboard shortcuts", on_dismiss: move |_| shortcuts.set(false),
                dl { class: "studio-keys",
                    for (key, action) in [("⌘ K, Ctrl K or /", "Find a page, a player or an action"),
                        ("g then h", "Home"), ("g then g", "Games"), ("g then s", "Servers"),
                        ("g then p", "Players"), ("g then c", "Content"), ("g then m", "Maps"),
                        ("n", "Use the blue button"), ("?", "Show keyboard shortcuts"),
                        ("↑ or ↓", "Move through results"), ("Enter", "Choose a result"), ("Esc", "Close the top window")] {
                        dt { kbd { "{key}" } } dd { "{action}" }
                    }
                }
            }
        }
        if let Some(open) = assistant().filter(|_| assistant_available(network, &catalog.read())) {
            crate::assistant::AssistantDrawer { client, open, on_dismiss: move |_| assistant.set(Some(false)) }
        }
        if switcher() && networks::offered(network, &networks.read()).is_empty() {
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
    fn recent_changes_track_the_visible_window_without_acknowledging_late_events() {
        let mut frame = live::Snapshot::default();
        frame.events.insert(8, "group.scale".into());
        let read = BTreeSet::from([8]);
        frame.events.insert(6, "role.create".into());
        let items = changes(&frame, &read);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].summary, "Someone changed how many servers run");
        assert!(!items[0].unread);
        assert_eq!(items[1].summary, "Someone created a role");
        assert!(items[1].unread);
        frame.events.remove(&8);
        frame.events.insert(9, "auth.login".into());
        assert_eq!(changes(&frame, &read), items[1..]);
    }
}
