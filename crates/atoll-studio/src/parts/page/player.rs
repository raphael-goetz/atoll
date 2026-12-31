//! Choose one player for an operation. The form keeps the reference. The
//! name is only for whoever looks at the screen.
use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, players::PlayerRef};
use atoll_ui::{Button, ButtonVariant, SearchField};
use dioxus::prelude::*;
use serde_json::json;

use crate::{instances::failure, players_board::visit_page, workspace::Session};

pub(super) const SEARCH: &str = "player.list";
/// Room for a few names. Another letter sorts out the rest.
const SHOWN: u16 = 8;

/// The names behind the references that somebody has chosen on this page.
#[derive(Clone, Copy)]
pub(in crate::parts) struct Names(pub(super) Signal<BTreeMap<String, String>>);

impl Names {
    pub(in crate::parts) fn get(self, reference: &str) -> Option<String> {
        self.0.read().get(reference).cloned()
    }
}

struct Found {
    players: Vec<(PlayerRef, String)>,
    more: bool,
}

/// The players whose names begin like this. Whoever is hidden from that list
/// answers to the whole name, for staff who may know about them.
async fn find(client: &Client, name: &str) -> Result<Found, ApiError> {
    let page = visit_page(client, &name.to_ascii_lowercase(), SHOWN, None).await?;
    let more = page.next_cursor.is_some();
    let rows = page.items.into_iter();
    let mut players: Vec<_> = rows.map(|row| (row.reference, row.name)).collect();
    if players.is_empty() {
        let input = json!({"name": name});
        match client.read::<PlayerRef>("player.lookup", &input).await {
            Ok(hidden) => players.push((hidden.output, name.to_owned())),
            Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::InvalidInput) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Found { players, more })
}

#[component]
pub(super) fn PlayerField(
    id: String,
    label: String,
    value: Option<String>,
    disabled: bool,
    on_choose: EventHandler<Option<String>>,
) -> Element {
    let session = use_context::<Session>();
    let names = use_context::<Names>();
    let mut typed = use_signal(String::new);
    let mut found = use_resource(move || {
        let name = typed.read().trim().to_owned();
        async move {
            if name.is_empty() {
                return None;
            }
            // Wait for a pause in the typing.
            #[cfg(target_arch = "wasm32")]
            crate::live::wait(250).await;
            let client = session.client.peek().clone();
            let result = find(&client, &name).await;
            session.checked("player picker", &result);
            Some(result)
        }
    });
    let chosen = value.map(|reference| names.get(&reference).unwrap_or(reference));
    let looking = chosen.is_none() && !typed.read().trim().is_empty();
    let answer = found.read();
    let result = answer.as_ref().and_then(Option::as_ref);
    rsx! {
        div { class:"ui-stack",
            SearchField { id:id.clone(), label:label.clone(), disabled,
                value:chosen.clone().unwrap_or_else(&*typed), placeholder:"Type a name",
                on_edit:move |next:String| {
                    typed.set(next);
                    on_choose.call(None);
                } }
            if looking {
                match result {
                    Some(Err(problem)) => rsx! {
                        p { role:"alert", {failure(problem)} }
                        Button { label:"Try again", on_press:move |_| found.restart() }
                    },
                    Some(Ok(rows)) if !rows.players.is_empty() => rsx! {
                        div { class:"ui-row", role:"group", aria_label:"Found for {label}",
                            for (reference,name) in rows.players.iter().cloned() {
                                Button { key:"{reference}", id:format!("{id}-{reference}"), label:name.clone(),
                                    variant:ButtonVariant::Secondary, disabled,
                                    on_press:move |_| {
                                        let Names(mut names) = names;
                                        names.write().insert(reference.to_string(), name.clone());
                                        typed.set(String::new());
                                        on_choose.call(Some(reference.to_string()));
                                    } }
                            }
                        }
                        if rows.more { p { class:"ui-caption", "More players match. Type more of the name." } }
                    },
                    Some(Ok(_)) if !found.pending() => rsx! {
                        p { role:"status", "Nobody with this name has been on this network." }
                    },
                    _ => rsx! { p { role:"status", "Looking for players…" } },
                }
            }
        }
    }
}
