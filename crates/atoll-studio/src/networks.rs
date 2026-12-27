//! The chooser needs the installation's visible networks even while the
//! workspace has an exact network scope. All other reads use the scoped client.

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, Choice, EmptyKind, EmptyState, Glyph, Modal,
    ModalKind, ReadState, Select, Skeleton, Tag, TagTone, TextField,
};
use dioxus::prelude::*;
use serde::Deserialize;

use crate::{Route, control, live, workspace::Session};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Network {
    pub(super) id: NetworkId,
    pub(super) name: String,
}

type Directory = ReadState<Vec<Network>>;

async fn visible_networks(client: Client) -> Result<Vec<Network>, ErrorCode> {
    control::list(&client, "network.list", serde_json::json!({}))
        .await
        .map_err(|error| error.code)
}

pub(super) fn use_directory(
    installation: Signal<Client>,
    catalog: Signal<Vec<OperationDescriptor>>,
    scoped: Option<Signal<Client>>,
    expired: EventHandler<()>,
) -> (Signal<Directory>, UseFuture) {
    let mut networks = use_signal(Directory::default);
    let mut updated = use_signal(String::new);
    let mut load = use_future(move || async move {
        loop {
            let can_list = catalog.peek().iter().any(|op| op.name == "network.list");
            let result = if can_list {
                match (visible_networks(installation()).await, scoped) {
                    // A staff member may have network.read only inside this
                    // network. The scoped directory returns just that entry.
                    (Err(ErrorCode::Forbidden), Some(client)) => visible_networks(client()).await,
                    (result, _) => result,
                }
            } else {
                Err(ErrorCode::Forbidden)
            };
            let state = match result {
                Ok(items) if items.is_empty() => Directory::Empty,
                Ok(mut items) => {
                    items.sort_by(|a, b| a.name.cmp(&b.name));
                    updated.set(live::now());
                    Directory::Ready(items)
                }
                Err(ErrorCode::Unauthorized) => {
                    expired.call(());
                    return;
                }
                Err(ErrorCode::Forbidden) => Directory::Failed {
                    message:
                        "Your role can’t list networks. Enter a network ID from your operator."
                            .into(),
                },
                Err(_) => match networks.peek().clone() {
                    Directory::Ready(data) | Directory::Stale { data, .. } => Directory::Stale {
                        data,
                        last_updated: updated.peek().clone(),
                    },
                    _ => Directory::Failed {
                        message: "Couldn’t load the network list. Retry or enter a network ID."
                            .into(),
                    },
                },
            };
            if *networks.peek() != state {
                networks.set(state);
            }
            live::wait(30_000).await;
        }
    });
    // Refresh on the same permission changes that update the console.
    let can_list = catalog.read().iter().any(|op| op.name == "network.list");
    let mut allowed = use_signal(|| can_list);
    use_effect(use_reactive((&can_list,), move |(current,)| {
        if *allowed.peek() != current {
            allowed.set(current);
            load.restart();
        }
    }));
    (networks, load)
}

pub(super) fn label(network: Option<NetworkId>, directory: &Directory) -> String {
    let Some(id) = network else {
        return "This installation".into();
    };
    if let Directory::Ready(items) | Directory::Stale { data: items, .. } = directory
        && let Some(item) = items.iter().find(|item| item.id == id)
    {
        return item.name.clone();
    }
    "Current network".into()
}

/// Keep one network as plain text. The manual ID fallback lives in Settings.
#[component]
pub(super) fn Menu(disabled: bool) -> Element {
    let session = use_context::<Session>();
    let directory = session.networks.read();
    let name = label(session.network, &directory);
    let route = use_route::<Route>();
    let items = match &*directory {
        Directory::Ready(items) | Directory::Stale { data: items, .. } if items.len() > 1 => items,
        _ => return rsx! { span { title: "{name}", "{name}" } },
    };
    rsx! {
        atoll_ui::Popover { id: "studio-networks", label: name, title: "Switch network", disabled,
            for item in items {
                Button { key: "{item.id}", label: item.name.clone(), variant: ButtonVariant::Quiet,
                    disabled: session.network == Some(item.id), shell_link: true,
                    href: route.with_network(Some(item.id)).to_string() }
            }
            if session.network.is_some() {
                Button { label: "This installation", variant: ButtonVariant::Quiet, shell_link: true,
                    href: route.with_network(None).to_string() }
            }
        }
    }
}

/// Preserve the destination across a scope change. The router remounts the
/// workspace and rechecks authorization before it shows the selected operation.
#[component]
fn Choices(
    id: String,
    on_select: EventHandler<NetworkId>,
    on_dismiss: Option<EventHandler<()>>,
) -> Element {
    let mut session = use_context::<Session>();
    let list = session.networks.read();
    let can_create = session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "network.create");
    rsx! {
        match &*list {
            Directory::Loading => rsx! { p { role: "status", "Loading networks…" } Skeleton {} },
            Directory::Empty => rsx! {
                EmptyState { title: "No networks yet", kind: EmptyKind::FirstUse, compact: true, illustration: true,
                    guidance: if can_create { "Create a network to get started." } else { "Ask your operator to create a network or grant access." },
                    action: can_create.then(|| rsx! {
                        Button { label: "Create a network", variant: ButtonVariant::Game,
                            href: Route::operations(None, "network.create".into()).to_string(), shell_link: true,
                            on_press: move |_| {
                                if let Some(dismiss) = on_dismiss { dismiss.call(()); }
                            },
                        }
                    })
                }
            },
            Directory::Failed { message } => rsx! {
                Alert { title: "Network list unavailable", body: message.clone(), tone: AlertTone::Warning }
            },
            Directory::Ready(items) | Directory::Stale { data: items, .. } => rsx! {
                if let Directory::Stale { last_updated, .. } = &*list {
                    Alert { tone: AlertTone::Warning, title: "Network list may be out of date.", body: "Last updated {last_updated}." }
                }
                Select { id, label: "Network",
                    value: session.network.filter(|id| items.iter().any(|n| n.id == *id))
                        .map(|id| id.to_string()).unwrap_or_default(),
                    options: std::iter::once(Choice::new("", "Choose a network"))
                        .chain(items.iter().map(|n| Choice::new(n.id.to_string(), &n.name))).collect(),
                    on_select: move |value: String| {
                        if let Ok(id) = value.parse() { on_select.call(id); }
                    }
                }
            }
        }
        if matches!(*list, Directory::Failed { .. } | Directory::Stale { .. }) {
            div { class: "ui-row",
                Button { label: "Retry network list", icon: Glyph::Retry, on_press: move |_| session.reload_networks.restart() }
            }
        }
    }
}

#[component]
pub(super) fn Required(operation: String) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let route = use_route::<Route>();
    rsx! {
        section { aria_label: "Network required",
            Card { title: "Choose a network", tag: rsx! { Tag { label: "Network required", tone: TagTone::Blue } },
                div { class: "ui-stack",
                    p { code { "{operation}" } " works within one network. Choose where to run it." }
                    Choices { id: "required-network", on_select: move |id| {
                        nav.push(route.with_network(Some(id)));
                    } }
                    if matches!(*session.networks.read(), Directory::Failed { .. }) {
                        div { class: "ui-row",
                            Button { label: "Enter network ID", variant: ButtonVariant::Primary, on_press: session.switch_network }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Picker(
    network: Option<NetworkId>,
    on_dismiss: EventHandler<()>,
    on_select: EventHandler<Option<NetworkId>>,
) -> Element {
    let mut value = use_signal(|| network.map(|id| id.to_string()).unwrap_or_default());
    let mut error = use_signal(|| None::<String>);
    rsx! {
        Modal { title: "Switch network", id: "network-picker", kind: ModalKind::Form, on_dismiss,
            actions: rsx! {
                Button { label: "This installation", on_press: move |_| on_select.call(None) }
            },
            div { class: "ui-stack",
                p { "Switching reloads permissions and clears any draft or review." }
                Choices { id: "switch-network", on_dismiss, on_select: move |id| on_select.call(Some(id)) }
                details { class: "ui-disclosure",
                    summary { "Enter a network ID" }
                    form { class: "ui-stack", method: "post", onsubmit: move |event| {
                        event.prevent_default();
                        match value.peek().trim().parse::<NetworkId>() {
                            Ok(id) => on_select.call(Some(id)),
                            Err(_) => error.set(Some("Enter a network ID starting with net_ and 26 uppercase ULID characters.".into())),
                        }
                    },
                        TextField { label: "Network ID", id: "network-id", value: value(), required: true,
                            on_edit: move |text| { value.set(text); error.set(None); }, error: error() }
                        Button { label: "Open network", variant: ButtonVariant::Primary, submit: true, on_press: |_| {} }
                    }
                }
            }
        }
    }
}
