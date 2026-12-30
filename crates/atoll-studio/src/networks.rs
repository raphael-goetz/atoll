//! The chooser needs the installation's visible networks even while the
//! workspace has an exact network scope. All other reads use the scoped client.

use atoll_client::Client;
use atoll_types::{ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, EmptyKind, EmptyState, Glyph, Modal, ModalKind,
    ReadState, Skeleton, TextField,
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

/// Never infer a new scope from a failed or out-of-date read.
pub(super) fn sole(directory: &Directory) -> Option<NetworkId> {
    if let Directory::Ready(items) = directory
        && let [only] = items.as_slice()
    {
        return Some(only.id);
    }
    None
}

pub(super) fn multiple(directory: &Directory) -> bool {
    matches!(directory, Directory::Ready(items) | Directory::Stale { data: items, .. } if items.len() > 1)
}

/// The networks in the header's menu. A single network needs no choice, unless
/// the open one has left the list. An old list cannot show that.
pub(super) fn offered(network: Option<NetworkId>, directory: &Directory) -> &[Network] {
    match directory {
        Directory::Ready(items) | Directory::Stale { data: items, .. } if items.len() > 1 => items,
        Directory::Ready(items)
            if network.is_some_and(|id| items.iter().all(|item| item.id != id)) =>
        {
            items
        }
        _ => &[],
    }
}

async fn visible_networks(client: Client) -> Result<Vec<Network>, ErrorCode> {
    control::list(&client, "network.directory", serde_json::json!({}))
        .await
        .map_err(|error| error.code)
}

pub(super) fn use_directory(
    installation: Signal<Client>,
    catalog: Signal<Vec<OperationDescriptor>>,
    expired: EventHandler<()>,
) -> (Signal<Directory>, UseFuture) {
    let mut networks = use_signal(Directory::default);
    let mut updated = use_signal(String::new);
    let mut load = use_future(move || async move {
        loop {
            // The active network's catalog cannot speak for other networks.
            // Refresh the complete authorized list even after a role changes.
            let state = match visible_networks(installation()).await {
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
                    message: "Ask whoever invited you to check your network access.".into(),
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
    let can_list = catalog
        .read()
        .iter()
        .any(|op| op.name == "network.directory");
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

fn header_name(network: Option<NetworkId>, directory: &Directory) -> Option<String> {
    let selected = network.or_else(|| sole(directory));
    if let Directory::Ready(items) | Directory::Stale { data: items, .. } = directory
        && let [only] = items.as_slice()
        && Some(only.id) == selected
        && only.name == "default"
    {
        return None;
    }
    Some(label(selected, directory))
}

/// Keep one named network as plain text, unless it is no longer the open one.
/// The manual ID fallback lives in Settings.
#[component]
pub(super) fn Menu(disabled: bool, expanded: Signal<bool>) -> Element {
    let session = use_context::<Session>();
    let directory = session.networks.read();
    let route = use_route::<Route>();
    let Some(name) = header_name(session.network, &directory) else {
        return rsx! {};
    };
    let items = offered(session.network, &directory);
    if items.is_empty() {
        return rsx! { span { title: "{name}", "{name}" } };
    }
    rsx! {
        atoll_ui::Popover { id: "studio-networks", label: name, title: "Switch network", disabled, expanded,
            for item in items {
                Button { key: "{item.id}", label: item.name.clone(), variant: ButtonVariant::Quiet,
                    disabled: session.network == Some(item.id), shell_link: true,
                    href: if session.network.is_none() && !matches!(route, Route::RetentionSettings { .. }) {
                        route.clone().in_network(item.id).to_string()
                    } else { route.with_network(Some(item.id)).to_string() } }
            }
            if session.network.is_some() {
                Button { label: "This installation", variant: ButtonVariant::Quiet, shell_link: true,
                    href: route.with_network(None).to_string() }
            }
        }
    }
}

/// Only the header offers a choice. A failed directory still permits a direct
/// link for a person whose role is scoped to a network they can't list.
#[component]
pub(super) fn DirectoryView() -> Element {
    let mut session = use_context::<Session>();
    let list = session.networks.read();
    let can_create = session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "network.create");
    rsx! {
        match &*list {
            Directory::Loading => rsx! { p { class: "ui-loading", role: "status", "Loading networks…" } Skeleton {} },
            Directory::Empty => rsx! {
                EmptyState { title: "No networks yet", kind: EmptyKind::FirstUse, compact: true, illustration: true,
                    guidance: if can_create { "Create a network to get started." } else { "Ask your operator to create a network or grant access." },
                    action: can_create.then(|| rsx! {
                        Button { label: "Create a network", variant: ButtonVariant::Game,
                            href: Route::operations(None, "network.create".into()).to_string(), shell_link: true,
                        }
                    })
                }
            },
            Directory::Failed { message } => rsx! {
                Alert { title: "Network list unavailable", body: message.clone(), tone: AlertTone::Warning }
                Button { label: "Enter network ID", on_press: session.switch_network }
            },
            Directory::Ready(items) | Directory::Stale { data: items, .. } => rsx! {
                if matches!(*list, Directory::Stale { .. }) {
                    Alert { tone: AlertTone::Warning, title: "The network list may be out of date.", body: "Check your connection and try again." }
                }
                if items.len() > 1 {
                    p { "Choose a network in the header to work in it." }
                } else if let Some(item) = items.first() {
                    p { "{item.name}" }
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
    rsx! {
        section { aria_label: "Network required", class: "ui-stack",
            h2 { "Choose a network" }
            p { code { "{operation}" } " works within one network." }
            DirectoryView {}
        }
    }
}

#[component]
pub(super) fn Picker(
    network: Option<NetworkId>,
    on_dismiss: EventHandler<()>,
    on_select: EventHandler<Option<NetworkId>>,
) -> Element {
    let session = use_context::<Session>();
    let mut value = use_signal(|| network.map(|id| id.to_string()).unwrap_or_default());
    let mut error = use_signal(|| None::<String>);
    if matches!(*session.networks.read(), Directory::Empty) {
        return rsx! { Modal { id: "network-picker", title: "Networks", on_dismiss, DirectoryView {} } };
    }
    rsx! {
        Modal { title: "Enter a network ID", id: "network-picker", kind: ModalKind::Form, on_dismiss,
            div { class: "ui-stack",
                p { "Switching reloads permissions and clears any draft or review." }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_unchanged_default_name_disappears_from_the_header() {
        let id = NetworkId::generate();
        let default = Network {
            id,
            name: "default".into(),
        };
        let named = Network {
            id: NetworkId::generate(),
            name: "Harbor".into(),
        };
        let one = Directory::Ready(vec![default.clone()]);
        assert_eq!(header_name(Some(id), &one), None);
        assert_eq!(label(Some(id), &one), "default");
        let both = Directory::Ready(vec![default, named.clone()]);
        assert_eq!(header_name(Some(id), &both).as_deref(), Some("default"));
        assert_eq!(
            header_name(None, &Directory::Ready(vec![named])).as_deref(),
            Some("Harbor")
        );
    }

    #[test]
    fn the_last_network_is_offered_only_when_the_open_one_is_gone() {
        let [open, other] = ["Harbor", "Lagoon"].map(|name| Network {
            id: NetworkId::generate(),
            name: name.into(),
        });
        let id = Some(open.id);
        let both = Directory::Ready(vec![open.clone(), other.clone()]);
        assert_eq!(offered(id, &both).len(), 2);
        assert!(offered(id, &Directory::Ready(vec![open])).is_empty());
        let left = vec![other];
        assert_eq!(offered(id, &Directory::Ready(left.clone())), left);
        // Without an open network the workspace opens the only one itself.
        assert!(offered(None, &Directory::Ready(left.clone())).is_empty());
        let stale = Directory::Stale {
            data: left,
            last_updated: String::new(),
        };
        assert!(offered(id, &stale).is_empty());
    }

    #[test]
    fn a_stale_directory_cannot_change_the_current_scope() {
        let only = Network {
            id: NetworkId::generate(),
            name: "Lagoon".into(),
        };
        assert_eq!(sole(&Directory::Ready(vec![only.clone()])), Some(only.id));
        assert_eq!(
            sole(&Directory::Stale {
                data: vec![only],
                last_updated: String::new()
            }),
            None
        );
        assert_eq!(sole(&Directory::Loading), None);
        assert_eq!(sole(&Directory::Empty), None);
    }
}
