//! Only the newest unanswered player line is needed on Home. Reading it via
//! support.get marks it delivered to staff. Do not fetch a whole conversation,
//! a note, or the same line again when the next list has the same sequence.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, players::Identity};
use dioxus::prelude::*;
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::json;

use super::data::{Access, Facts, Ticket, record};
use crate::{instances::read, support::inbox::Author};

pub(super) struct Preview {
    pub(super) player: String,
    last: u64,
    pub(super) name: Option<String>,
    pub(super) body: String,
}

impl Preview {
    pub(super) fn matches(&self, ticket: &Ticket) -> bool {
        self.last == ticket.last && self.player == ticket.player && ticket.unanswered != 0
    }
}

#[derive(Deserialize)]
struct Thread {
    ticket: Ticket,
    messages: Vec<Line>,
}

#[derive(Deserialize)]
struct Line {
    seq: u64,
    from: Author,
    body: String,
}

impl Thread {
    fn preview(self, requested: &Ticket) -> Option<Preview> {
        let line = self.messages.into_iter().last()?;
        // A reply, reassignment or closure can race the list read.
        if self.ticket.id != requested.id
            || self.ticket.player != requested.player
            || self.ticket.last != requested.last
            || self.ticket.waiting_since.is_none()
            || self.ticket.unanswered == 0
            || line.seq != requested.last
            || line.from != Author::Player
            || line.body == "[Message text needs a staff session]"
        {
            return None;
        }
        let body = line.body.split_whitespace().collect::<Vec<_>>().join(" ");
        (!body.is_empty()).then_some(Preview {
            player: requested.player.clone(),
            last: requested.last,
            name: None,
            body,
        })
    }
}

pub(super) async fn refresh(
    memory: crate::live::memory::Memory,
    client: &Client,
    access: &Access,
    mut facts: Signal<Facts>,
) -> Result<(), ApiError> {
    let list = facts.peek().support.clone().unwrap_or_default();
    if list.is_empty() || !access.reads.contains("support.get") {
        facts.write().previews.clear();
        record(facts, "player messages", true);
        return Ok(());
    }

    let waiting: BTreeMap<_, _> = list
        .iter()
        .filter(|t| t.waiting_since.is_some() && t.unanswered > 0)
        .map(|t| (t.id, t))
        .collect();
    facts
        .write()
        .previews
        .retain(|id, p| waiting.get(id).is_some_and(|t| p.matches(t)));
    let missing: Vec<_> = list
        .iter()
        .filter(|t| waiting.contains_key(&t.id) && !facts.peek().previews.contains_key(&t.id))
        .take(5)
        .collect();
    let mut reads = stream::iter(missing)
        .map(|ticket| async move {
            let input = json!({"id":ticket.id, "limit":1});
            (ticket, read::<Thread>(client, "support.get", &input).await)
        })
        .buffer_unordered(2);
    let mut complete = true;
    while let Some((ticket, result)) = reads.next().await {
        match result {
            Ok(thread) => {
                if let Some(preview) = thread.preview(ticket) {
                    facts.write().previews.insert(ticket.id, preview);
                }
            }
            Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
            Err(error) if error.code == ErrorCode::Forbidden => {
                memory.refused("support.get");
                facts.write().previews.clear();
                record(facts, "player messages", true);
                return Ok(());
            }
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(_) => complete = false,
        }
    }

    // The directory contains only online players. Resolve each absent author
    // once, including players who have left since asking for help.
    if access.reads.contains("player.resolve") {
        let offline = {
            let data = facts.peek();
            let online: BTreeSet<_> = data
                .directory
                .iter()
                .flat_map(|d| &d.players)
                .map(|p| &p.reference)
                .collect();
            data.previews
                .values()
                .filter(|p| p.name.is_none() && !online.contains(&p.player))
                .map(|p| p.player.clone())
                .collect::<BTreeSet<_>>()
        };
        for reference in offline.into_iter().take(5) {
            let name =
                match read::<Identity>(client, "player.resolve", &json!({"reference":reference}))
                    .await
                {
                    Ok(person) => Some(person.profile.name),
                    Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
                    Err(error)
                        if matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound) =>
                    {
                        None
                    }
                    Err(_) => {
                        complete = false;
                        continue;
                    }
                };
            for preview in facts
                .write()
                .previews
                .values_mut()
                .filter(|p| p.player == reference)
            {
                preview.name.clone_from(&name);
            }
        }
    }
    if complete {
        memory.restored("support.get");
    }
    record(facts, "player messages", complete);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{TicketId, Timestamp};

    #[test]
    fn palette_distinguishes_waiting_players_even_after_they_leave() {
        use super::super::{model::Home, need_actions};
        let network = atoll_types::NetworkId::generate();
        let mut access = Access::default();
        access.actions.insert("support.reply".into());
        access.reads.insert("support.get".into());
        let mut facts = Facts::default();
        let mut tickets = Vec::new();
        for (player, name) in [("first", "Guest42"), ("second", "Diver")] {
            let id = TicketId::generate();
            tickets.push(
                serde_json::from_value(json!({"id":id, "player":player,
                "waiting_since":Timestamp::now(), "unanswered":1, "last":3}))
                .unwrap(),
            );
            facts.previews.insert(
                id,
                Preview {
                    player: player.into(),
                    last: 3,
                    name: Some(name.into()),
                    body: "Private words".into(),
                },
            );
        }
        facts.support = Some(tickets);
        let actions = |facts: &Facts| {
            need_actions(&Home::new(facts, &access, Some(network), None, Timestamp::now()).needs)
        };
        let commands = actions(&facts);
        assert_eq!(commands[0].name, "Answer Guest42");
        assert_eq!(commands[1].name, "Answer Diver");
        assert!(commands[0].target != commands[1].target);
        assert!(
            commands
                .iter()
                .all(|command| !command.words.contains("Private words"))
        );
        facts.previews.clear();
        assert_eq!(actions(&facts).len(), 1);
    }

    #[test]
    fn losing_message_access_never_leaves_a_quote_in_the_row_or_command() {
        use super::super::model::Home;
        let id = TicketId::generate();
        let now = Timestamp::now();
        let network = atoll_types::NetworkId::generate();
        let mut data = Facts {
            support: Some(
                serde_json::from_value(json!([{"id":id,"player":"guest","unanswered":1,
                "last":3,"waiting_since":now}]))
                .unwrap(),
            ),
            ..Default::default()
        };
        data.previews.insert(
            id,
            Preview {
                player: "guest".into(),
                last: 3,
                name: Some("Guest42".into()),
                body: "Private words".into(),
            },
        );
        let mut access = Access::default();
        access.reads.insert("support.get".into());
        let shown = Home::new(&data, &access, Some(network), None, now);
        assert_eq!(shown.needs[0].excerpt.as_deref(), Some("Private words"));
        assert!(!shown.needs[0].command.contains("Private words"));
        let hidden = Home::new(&data, &Access::default(), Some(network), None, now);
        assert!(hidden.needs[0].excerpt.is_none());
        assert_eq!(hidden.needs[0].title, "A player is waiting for an answer");
        assert_eq!(hidden.needs[0].detail, "1 unanswered message");
    }

    #[test]
    fn only_a_current_player_line_can_be_shown() {
        let row = json!({"id":TicketId::generate(),"player":"guest","unanswered":1,
            "last":3,"waiting_since":Timestamp::now()});
        let ticket: Ticket = serde_json::from_value(row.clone()).unwrap();
        let preview = |seq: u64, from: serde_json::Value, body: &str| {
            let thread: Thread = serde_json::from_value(json!({"ticket":row,
                "messages":[{"seq":seq,"from":from,"body":body}]}))
            .unwrap();
            thread.preview(&ticket)
        };
        assert_eq!(
            preview(3, json!("player"), "My time\n is missing")
                .unwrap()
                .body,
            "My time is missing"
        );
        assert!(preview(3, json!({"staff":"owner"}), "Staff reply").is_none());
        assert!(preview(4, json!("player"), "New question").is_none());
        assert!(preview(3, json!("player"), "[Message text needs a staff session]").is_none());
    }
}
