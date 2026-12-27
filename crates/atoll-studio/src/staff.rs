//! Player directories and staff tools. Session actions always carry the
//! exact epoch and destination offered by the authenticated directory.
mod change;
mod chat;
pub(crate) use change::{Change, problem};
mod desk;
pub(crate) mod history;
mod observation;
mod privacy;
pub(crate) mod sanctions;
pub(crate) use privacy::Privacy;
#[cfg(test)]
pub(crate) mod tests;

use atoll_client::Client;
use atoll_types::{
    ApiError, InstanceId, OperationDescriptor, Timestamp,
    players::{PlayerRef, Session},
};
use atoll_ui::{
    Button, ButtonVariant, Select,
    page::{Ago, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::workspace::Session as Workspace;
pub(crate) use chat::ChatScreen;
pub(crate) use desk::{Desk, Roster, Tab};
pub(crate) use observation::Move;

/// Directory listing and its live subscription.
pub(crate) const DIRECTORY: &str = "player.directory";
/// Chat stream page and its live subscription.
pub(crate) const STREAM: &str = "chat.stream";
const OBSERVE: &str = "observe.start";

pub(crate) fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog.iter().any(|op| op.name == name)
}

/// The directory page appears in navigation only with its operation.
pub(crate) fn directory_available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, DIRECTORY)
}

/// The chat page appears in navigation only with its operation.
pub(crate) fn chat_available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, STREAM)
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Entry {
    pub reference: PlayerRef,
    pub name: String,
    pub server: InstanceId,
    pub online_since: Timestamp,
    pub session: Option<Session>,
    pub actions: Vec<String>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
pub(crate) struct Listing {
    pub players: Vec<Entry>,
    pub total: u32,
}

async fn listing(client: &Client, query: &str, server: &str) -> Result<Listing, ApiError> {
    let mut input = json!({"limit": 500});
    if !query.trim().is_empty() {
        input["query"] = json!(query.trim());
    }
    if let Ok(server) = server.parse::<InstanceId>() {
        input["server"] = json!(server);
    }
    Ok(client.read::<Listing>(DIRECTORY, &input).await?.output)
}

#[component]
pub(super) fn PlayersScreen() -> Element {
    rsx! { Desk { tab: Tab::Online, Directory {} } }
}

#[component]
pub(crate) fn Directory() -> Element {
    let mut roster = use_context::<Roster>();
    let mut server = use_signal(String::new);
    let mut sort = use_signal(|| {
        let saved = atoll_ui::preferences::read("sort", "player-directory")
            .filter(|v| *v < 6)
            .unwrap_or_default();
        (saved / 2, saved % 2 == 1)
    });
    let query = (roster.query)().trim().to_lowercase();
    let everyone = roster.tab == Tab::Everyone;
    let selected = roster.selected();
    let entries = roster.entries.read();
    let listing = match &*entries {
        None => return rsx! { Waiting { what: "players" } },
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Couldn’t load the players", body: crate::instances::failure(error),
                    on_retry: move |_| roster.entries.restart() }
            };
        }
        Some(Ok(listing)) => listing,
    };
    let mut rows = listing
        .players
        .iter()
        .filter(|entry| {
            (server().is_empty() || entry.server.to_string() == server())
                && entry.name.to_lowercase().contains(&query)
        })
        .collect::<Vec<_>>();
    let (column, reverse) = sort();
    rows.sort_by(|a, b| {
        let order = match column {
            1 => roster.location(a).cmp(&roster.location(b)),
            2 => a.online_since.cmp(&b.online_since),
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        if reverse { order.reverse() } else { order }
    });
    let hit = (roster.searched)().filter(|(reference, name)| {
        everyone
            && server().is_empty()
            && name.to_lowercase().contains(&query)
            && !listing.players.iter().any(|e| e.reference == *reference)
    });
    let choices = roster.server_choices();
    let filtered = !server().is_empty() || !query.is_empty();
    rsx! {
        section { class: "players-directory", aria_label: roster.tab.label(),
            if everyone {
                p { class: "ui-caption", "Enter a full name above to find someone who is offline." }
            }
            if choices.len() > 2 || !server().is_empty() {
                details { class: "players-filter", open: !server().is_empty(),
                    summary { "Filter by server" }
                    Select { id: "directory-server", label: "Server", value: server(), options: choices,
                        on_select: move |value| server.set(value) }
                }
            }
            if !rows.is_empty() || hit.is_some() {
                table { id: "player-directory", class: "players-table",
                    thead { tr {
                        for (i, label) in ["Name", "Where", "Since"].into_iter().enumerate() {
                            th { scope: "col",
                                aria_sort: if i != column { "none" } else if reverse { "descending" } else { "ascending" },
                                button { r#type: "button", onclick: move |_| {
                                    let descending = column == i && !reverse;
                                    atoll_ui::preferences::write("sort","player-directory",i*2+usize::from(descending));
                                    sort.set((i, descending));
                                }, "{label}" }
                            }
                        }
                    } }
                    tbody {
                        if let Some((reference, name)) = hit {
                            tr { class: "players-selected",
                                th { scope: "row", crate::player::PlayerName { reference, name } }
                                td { colspan: "2", "Found by name" }
                            }
                        }
                        for row in rows {
                            tr { key: "{row.reference}", class: if selected.as_deref() == Some(&row.reference.to_string()) { "players-selected" },
                                th { scope: "row", crate::player::PlayerName { reference: row.reference, name: row.name.clone() } }
                                td { "{roster.location(row)}" }
                                td { class: "players-muted", Ago { at: row.online_since.to_string() } }
                            }
                        }
                    }
                }
                if listing.total as usize > listing.players.len() {
                    p { class: "ui-caption", "Showing up to 500 of {listing.total} players. Find others by their full name." }
                }
            } else if filtered {
                p { role: "status", "No players match these filters. Enter a full name above to search offline too." }
                Button { label: "Clear filters", variant: ButtonVariant::Ghost, on_press: move |_| {
                    roster.query.set(String::new());
                    server.set(String::new());
                } }
            } else {
                p { role: "status", "Nobody is online. Players appear here when they join a server." }
            }
        }
    }
}
