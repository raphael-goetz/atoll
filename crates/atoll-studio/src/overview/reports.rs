//! The case listing withholds preserved evidence. Project only the subject
//! and the original reason, and never request an individual report on Home.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{
    ApiError, CaseId, ErrorCode,
    players::{Identity, PlayerRef},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::data::{Access, Facts, record};
use crate::instances::read;

pub(super) type Summaries = BTreeMap<CaseId, Summary>;

#[derive(Clone)]
pub(super) struct Summary {
    pub subject: PlayerRef,
    pub name: Option<String>,
    pub reason: String,
}

#[derive(Deserialize)]
struct Listing {
    case: Report,
}

#[derive(Deserialize)]
struct Report {
    id: CaseId,
    subject: PlayerRef,
    timeline: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    kind: Kind,
}

#[derive(Deserialize)]
struct Kind {
    reported: Option<Statement>,
}

#[derive(Deserialize)]
struct Statement {
    reason: String,
}

impl Report {
    fn summary(self, name: Option<String>) -> Summary {
        let reason = self
            .timeline
            .into_iter()
            .find_map(|event| event.kind.reported)
            .map(|report| report.reason)
            .unwrap_or_default();
        Summary {
            subject: self.subject,
            name,
            reason,
        }
    }
}

pub(super) async fn refresh(
    memory: crate::live::memory::Memory,
    client: &Client,
    access: &Access,
    mut facts: Signal<Facts>,
) -> Result<(), ApiError> {
    let rows = facts.peek().reports.clone().unwrap_or_default();
    if rows.is_empty() || !access.reads.contains("moderation.case.list") {
        facts.write().report_details.clear();
        record(facts, "report details", true);
        return Ok(());
    }
    let mut pending = BTreeMap::new();
    let mut missed = BTreeSet::new();
    for (claimed, status) in [(false, "open"), (true, "claimed")] {
        let ids: BTreeSet<_> = rows
            .iter()
            .filter(|row| row.claimed == claimed)
            .map(|row| row.id)
            .collect();
        if ids.is_empty() {
            continue;
        }
        // The server cuts long answers. Follow them to the end, or a report
        // behind the cut stands on Home without a name.
        let input = json!({"status":status,"limit":100});
        match crate::control::list::<Listing>(client, "moderation.case.list", input).await {
            Ok(items) => {
                for item in items {
                    if ids.contains(&item.case.id) {
                        pending.insert(item.case.id, item.case);
                    }
                }
            }
            Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
            Err(error) if error.code == ErrorCode::Forbidden => {
                memory.refused("moderation.case.list");
                facts.write().report_details.clear();
                record(facts, "report details", true);
                return Ok(());
            }
            Err(_) => missed.extend(ids),
        }
    }

    let mut names: BTreeMap<_, _> = facts
        .peek()
        .directory
        .iter()
        .flat_map(|d| &d.players)
        .map(|p| (p.reference.clone(), Some(p.name.clone())))
        .collect();
    for preview in facts.peek().previews.values() {
        if let Some(name) = &preview.name {
            names
                .entry(preview.player.clone())
                .or_insert_with(|| Some(name.clone()));
        }
    }
    // A report's subject does not change while it stays on the list.
    // Let the online directory override the previous name after a new visit.
    for summary in facts.peek().report_details.values() {
        if let Some(name) = &summary.name {
            names
                .entry(summary.subject.to_string())
                .or_insert_with(|| Some(name.clone()));
        }
    }
    let mut complete = missed.is_empty();
    let mut details = Summaries::new();
    // Bound extra lookups for offline subjects, prioritizing the oldest cases.
    let mut remaining = 5;
    for row in rows {
        let Some(report) = pending.remove(&row.id) else {
            if missed.contains(&row.id)
                && let Some(previous) = facts.peek().report_details.get(&row.id)
            {
                details.insert(row.id, previous.clone());
            }
            continue;
        };
        let key = report.subject.to_string();
        if remaining > 0 && !names.contains_key(&key) && access.reads.contains("player.resolve") {
            remaining -= 1;
            let name = match read::<Identity>(
                client,
                "player.resolve",
                &json!({"reference":report.subject}),
            )
            .await
            {
                Ok(person) => Some(person.profile.name),
                Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
                Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound) => {
                    None
                }
                Err(_) => {
                    complete = false;
                    None
                }
            };
            names.insert(key.clone(), name);
        }
        details.insert(row.id, report.summary(names.get(&key).cloned().flatten()));
    }
    facts.write().report_details = details;
    if complete {
        memory.restored("moderation.case.list");
    }
    record(facts, "report details", complete);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_report_statement_reaches_the_home_row() {
        let entry: Listing = serde_json::from_value(json!({"case":{
            "id":CaseId::generate(), "subject": PlayerRef::generate(),
            "timeline":[
                {"kind":{"commented":{"text":"Private note"}}},
                {"kind":{"reported":{"reason":"Advertising in chat","reporter":"Confidential"}}},
                {"kind":{"reported":{"reason":"Duplicate"}}}
            ]
        }}))
        .unwrap();
        let summary = entry.case.summary(None);
        assert_eq!(summary.reason, "Advertising in chat");
        assert!(summary.name.is_none());
    }
}
