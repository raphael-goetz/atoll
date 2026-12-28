//! Shared profile summary. Reuse the current page before doing a lookup.
use super::{KnownPlayer, Roster, visit_page};
use crate::staff::history::When;
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, Page, players::PlayerRef};
use atoll_ui::format_number;
use dioxus::prelude::*;
use serde_json::json;

#[derive(Clone, Copy)]
pub(super) struct CachedVisits(pub Signal<Vec<KnownPlayer>>);

fn duration(seconds: u64) -> String {
    if seconds < 3600 {
        return crate::support::age(seconds);
    }
    let hours = seconds / 3600;
    let unit = if hours == 1 { "hour" } else { "hours" };
    format!("{} {unit}", format_number(hours))
}

pub(crate) fn cached_visit(reference: PlayerRef) -> Option<KnownPlayer> {
    let CachedVisits(cache) = try_consume_context()?;
    cache
        .peek()
        .iter()
        .find(|row| row.reference == reference)
        .cloned()
}

/// The reference, never a possibly reassigned name, selects the subject.
/// On an older server, use a known prefix or a single recent page. A miss
/// in a partial page is not evidence that the player no longer exists.
pub(crate) async fn lookup_visit(
    client: &Client,
    reference: PlayerRef,
    name: Option<&str>,
) -> Result<KnownPlayer, ApiError> {
    let request = json!({"reference":reference,"limit":1});
    let missing = || ApiError::new(ErrorCode::NotFound, "Player not found.");
    let ask = async || {
        client
            .read::<Page<KnownPlayer>>("player.list", &request)
            .await
    };
    match crate::live::reads::patient(ask).await {
        Ok(response) => response
            .output
            .items
            .into_iter()
            .find(|row| row.reference == reference)
            .ok_or_else(missing),
        Err(error) if error.code == ErrorCode::InvalidInput => {
            let mut cursor = None;
            loop {
                let page = visit_page(client, name.unwrap_or_default(), 100, cursor).await?;
                if let Some(row) = page
                    .items
                    .into_iter()
                    .find(|row| row.reference == reference)
                {
                    return Ok(row);
                }
                let Some(next) = page.next_cursor else {
                    return Err(missing());
                };
                if name.is_none() {
                    return Err(error);
                }
                cursor = Some(next);
            }
        }
        Err(error) => Err(error),
    }
}

#[component]
pub(crate) fn VisitInfo(reference: PlayerRef, row: Option<KnownPlayer>) -> Element {
    let roster = use_context::<Roster>();
    let live = roster.entry(reference);
    let has_sessions = crate::staff::use_allowed("player.sessions");
    let summary = row
        .filter(|_| has_sessions())
        .and_then(|row| Some((row.first_seen?, row.visits?, row.seconds)));
    rsx! {
        if let Some(entry) = live.filter(|entry| entry.session.is_none()) {
            p { class: "ui-caption", "Joined this server " When { at: entry.online_since.to_string() } }
        }
        if let Some((first, visits, seconds)) = summary {
            p { class: "ui-caption",
                "First seen " When { at: first.to_string() }
                " · {format_number(visits)}"
                if visits == 1 { " visit" } else { " visits" }
                if let Some(seconds) = seconds.filter(|n| *n > 0) { " · {duration(seconds)} in total" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_name_and_last_visit_do_not_require_session_history() {
        let reference = PlayerRef::generate();
        let now = atoll_types::Timestamp::now();
        let row: KnownPlayer = serde_json::from_value(json!({
            "reference":reference,"name":"Diver","last_seen":now,"online":false
        }))
        .unwrap();
        assert_eq!(row.name, "Diver");
        assert_eq!(row.last_seen, Some(now));
        assert_eq!(
            (row.first_seen, row.visits, row.seconds),
            (None, None, None)
        );
    }
}
