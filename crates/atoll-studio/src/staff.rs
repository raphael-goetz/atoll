//! Player directories and staff tools. Session actions always carry the
//! exact epoch and destination offered by the authenticated directory.
mod change;
mod chat;
pub(crate) use change::{About, Change, Decisions, problem};
mod desk;
pub(crate) mod history;
mod observation;
mod privacy;
pub(crate) mod sanctions;
pub(crate) mod takeback;
pub(crate) use privacy::Privacy;
#[cfg(test)]
pub(crate) mod tests;

use atoll_client::Client;
use atoll_types::{
    ApiError, InstanceId, OperationDescriptor, Timestamp,
    players::{PlayerRef, Session},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::workspace::Session as Workspace;
pub(crate) use chat::ChatScreen;
pub(crate) use desk::{Desk, Roster, Tab};
pub(crate) use observation::Watch;

/// Directory listing and its live subscription.
pub(crate) const DIRECTORY: &str = "player.directory";
/// Chat stream page and its live subscription.
pub(crate) const STREAM: &str = "chat.stream";
const OBSERVE: &str = "observe.start";

pub(crate) fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog.iter().any(|op| op.name == name)
}

/// Observe the permission boundary, never individual catalog refreshes.
pub(crate) fn use_allowed(operation: &'static str) -> Memo<bool> {
    let workspace = use_context::<Workspace>();
    use_memo(move || offers(&workspace.catalog.read(), operation))
}

pub(crate) async fn minute() {
    crate::live::wait(60_000).await;
    crate::live::wait_until_visible().await;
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
    #[serde(default)]
    pub edition: atoll_types::players::Edition,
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
    #[serde(default)]
    pub bedrock: u32,
}

pub(crate) async fn listing(
    client: &Client,
    query: &str,
    server: &str,
) -> Result<Listing, ApiError> {
    let mut input = json!({"limit": 500});
    if !query.trim().is_empty() {
        input["query"] = json!(query.trim());
    }
    if let Ok(server) = server.parse::<InstanceId>() {
        input["server"] = json!(server);
    }
    let answer =
        crate::live::reads::patient(async || client.read::<Listing>(DIRECTORY, &input).await);
    Ok(answer.await?.output)
}

#[component]
pub(super) fn PlayersScreen() -> Element {
    rsx! { crate::players_board::Players {} }
}
