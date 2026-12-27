//! A single staff queue. Only the selected row fetches a full case or thread.
use std::cmp::Reverse;

use atoll_client::Client;
use atoll_types::{ApiError, CaseId, NetworkId, TicketId, Timestamp, players::PlayerRef};
use atoll_ui::Glyph;

use super::{Ticket, ticket_link, timeline};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Conversation(TicketId),
    Report(CaseId),
}

impl Target {
    pub(super) fn parse(id: &str) -> Option<Self> {
        id.parse()
            .ok()
            .map(Self::Conversation)
            .or_else(|| id.parse().ok().map(Self::Report))
    }

    pub(super) fn id(self) -> String {
        match self {
            Self::Conversation(id) => id.to_string(),
            Self::Report(id) => id.to_string(),
        }
    }

    pub(super) fn link(self, network: NetworkId) -> String {
        match self {
            Self::Conversation(id) => ticket_link(network, id),
            Self::Report(id) => timeline::link(network, id),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Entry {
    pub target: Target,
    pub player: PlayerRef,
    pub icon: Glyph,
    pub kind: &'static str,
    pub reason: Option<String>,
    pub waiting: Option<Timestamp>,
    pub updated: Timestamp,
    pub status: &'static str,
}

impl From<&Ticket> for Entry {
    fn from(ticket: &Ticket) -> Self {
        Self {
            target: Target::Conversation(ticket.id),
            player: ticket.player,
            icon: Glyph::Chat,
            kind: "Conversation",
            reason: None,
            waiting: ticket.waiting_since,
            updated: ticket.updated_at,
            status: match ticket.state {
                super::State::Unassigned => "",
                state => state.label(),
            },
        }
    }
}

impl From<timeline::View> for Entry {
    fn from(view: timeline::View) -> Self {
        let case = view.case;
        let (icon, kind) = if case.is_appeal() {
            (Glyph::Retry, "Appeal")
        } else {
            (Glyph::Shield, "Report")
        };
        Self {
            target: Target::Report(case.id),
            player: case.subject,
            icon,
            kind,
            reason: Some(case.reason().to_owned()),
            waiting: (case.status != "resolved").then(|| case.waiting_since()),
            updated: case.updated_at(),
            status: match (case.status.as_str(), case.priority.as_str()) {
                ("claimed", "high") => "Claimed, high priority",
                ("claimed", _) => "Claimed",
                (_, "high") => "High priority",
                _ => "",
            },
        }
    }
}

pub(super) async fn reports(client: &Client, filter: &str) -> Result<Vec<Entry>, ApiError> {
    let found = match filter {
        "mine" => timeline::queue(client, "claimed", true).await?,
        "ended" => timeline::queue(client, "resolved", false).await?,
        _ => {
            let open = timeline::queue(client, "open", false).await?;
            let mut claimed = timeline::queue(client, "claimed", false).await?;
            // A claim between the two reads can put a case in both pages.
            let ids = claimed
                .iter()
                .map(|view| view.case.id)
                .collect::<std::collections::BTreeSet<_>>();
            claimed.extend(open.into_iter().filter(|view| !ids.contains(&view.case.id)));
            claimed
        }
    };
    Ok(found.into_iter().map(Entry::from).collect())
}

/// Players waiting longest come first. Follow them with threads that need
/// no answer, in order of most recent activity (also the order for Done).
pub(super) fn merge(tickets: &[Ticket], reports: &[Entry]) -> Vec<Entry> {
    let mut list: Vec<_> = tickets
        .iter()
        .map(Entry::from)
        .chain(reports.iter().cloned())
        .collect();
    list.sort_by_key(|row| (row.waiting.is_none(), row.waiting, Reverse(row.updated)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn case(status: &str, when: &str, appeal: Option<&str>) -> Entry {
        let mut timeline = vec![];
        if let Some(at) = appeal {
            timeline.push(json!({"at": at, "revision": 2,
                "kind":{"appeal_filed":{"appeal":atoll_types::AppealId::generate()}}}));
        }
        let view: timeline::View = serde_json::from_value(json!({
            "case":{"id":CaseId::generate(),"subject":PlayerRef::generate(),
                "revision":2,"status":status,"created_at":when,"priority":"normal",
                "timeline":timeline,"evidence":[]},
            "intact":[],"withheld":false
        }))
        .unwrap();
        Entry::from(view)
    }

    #[test]
    fn appeals_wait_from_filing_and_all_kinds_share_one_order() {
        let ticket = super::super::tests::thread().ticket;
        let report = case("open", "2026-12-23T12:00:00Z", None);
        let appeal = case(
            "claimed",
            "2026-12-10T09:00:00Z",
            Some("2026-12-23T17:00:00Z"),
        );
        let mut answered = ticket.clone();
        answered.id = TicketId::generate();
        answered.waiting_since = None;
        let rows = merge(&[answered, ticket], &[appeal, report]);
        let kinds: Vec<_> = rows.iter().map(|row| row.kind).collect();
        assert_eq!(kinds, ["Report", "Conversation", "Appeal", "Conversation"]);
        assert_eq!(rows[2].status, "Claimed");
        for entry in rows {
            assert_eq!(Target::parse(&entry.target.id()), Some(entry.target));
        }
        assert_eq!(Target::parse("invalid"), None);
    }

    #[test]
    fn finished_work_is_sorted_by_last_activity_across_both_sources() {
        let mut closed = super::super::tests::thread().ticket;
        closed.waiting_since = None;
        closed.state = super::super::State::Closed;
        let earlier = case("resolved", "2026-12-23T12:00:00Z", None);
        let later = case("resolved", "2026-12-23T18:00:00Z", None);
        let expected = [
            later.target,
            Target::Conversation(closed.id),
            earlier.target,
        ];
        let rows = merge(&[closed], &[earlier, later]);
        assert_eq!(
            rows.iter().map(|entry| entry.target).collect::<Vec<_>>(),
            expected
        );
    }
}
