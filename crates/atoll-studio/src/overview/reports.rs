//! The case listing withholds preserved evidence. Project only the subject
//! and the original reason, and never request an individual report on Home.

use std::collections::{BTreeMap, BTreeSet};

use atoll_client::Client;
use atoll_types::{
    ApiError, CaseId, ErrorCode, Timestamp,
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
    client: &Client,
    access: &Access,
    mut facts: Signal<Facts>,
) -> Result<(), ApiError> {
    let rows = facts
        .peek()
        .reports
        .clone()
        .filter(|_| access.reads.contains("moderation.case.list"))
        .unwrap_or_default();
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
        // The list covers the newest hundred per status. Older cases keep
        // their exact links and age even when no summary is available.
        let input = json!({"status":status,"limit":ids.len().min(100)});
        match read::<Vec<Listing>>(client, "moderation.case.list", &input).await {
            Ok(items) => {
                for item in items {
                    if ids.contains(&item.case.id) {
                        pending.insert(item.case.id, item.case);
                    }
                }
            }
            Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
            Err(error) if error.code == ErrorCode::Forbidden => {
                facts.write().report_details.clear();
                record(facts, "report details", true);
                return Ok(());
            }
            Err(_) => missed.extend(ids),
        }
    }

    // Tickets can outlive the session in the online directory. Share the
    // existing lookup budget with reports, including when there are no reports.
    let mut waiting: Vec<_> = facts
        .peek()
        .support
        .iter()
        .flatten()
        .filter_map(|ticket| Some((ticket.waiting_since?, ticket.player.clone())))
        .collect();
    waiting.sort();
    let subjects = waiting
        .into_iter()
        .map(|(_, player)| player)
        .chain(rows.iter().filter_map(|row| {
            pending
                .get(&row.id)
                .map(|report| report.subject.to_string())
        }));
    let names = subject_names(client, access, facts, subjects).await?;
    let mut details = Summaries::new();
    for row in rows {
        if let Some(report) = pending.remove(&row.id) {
            let name = names.get(&report.subject.to_string()).cloned();
            details.insert(row.id, report.summary(name));
        } else if missed.contains(&row.id)
            && let Some(previous) = facts.peek().report_details.get(&row.id)
        {
            details.insert(row.id, previous.clone());
        }
    }
    facts.write().report_details = details;
    record(facts, "report details", missed.is_empty());
    Ok(())
}

async fn subject_names(
    client: &Client,
    access: &Access,
    mut facts: Signal<Facts>,
    subjects: impl Iterator<Item = String>,
) -> Result<BTreeMap<String, String>, ApiError> {
    let mut names: BTreeMap<_, _> = facts
        .peek()
        .directory
        .iter()
        .flat_map(|d| &d.players)
        .map(|p| (p.reference.clone(), p.name.clone()))
        .collect();
    if access.reads.contains("support.get") {
        for preview in facts.peek().previews.values() {
            if let Some(name) = &preview.name {
                names
                    .entry(preview.player.clone())
                    .or_insert_with(|| name.clone());
            }
        }
    }
    if !access.reads.contains("player.resolve") {
        facts.write().offline_names.clear();
        return Ok(names);
    }
    let mut seen = BTreeSet::new();
    let offline: Vec<_> = subjects
        .filter(|id| !names.contains_key(id) && seen.insert(id.clone()))
        .take(5)
        .collect();
    let now = Timestamp::now();
    let due = facts
        .peek()
        .names_checked
        .and_then(|at| now.duration_since(at))
        .is_none_or(|age| age.as_secs() >= 60);
    let mut kept = facts.peek().offline_names.clone();
    kept.retain(|id, _| offline.contains(id));
    if due && !offline.is_empty() {
        for id in offline {
            match read::<Identity>(client, "player.resolve", &json!({"reference":id})).await {
                Ok(person) => {
                    kept.insert(id, person.profile.name);
                }
                Err(error) if error.code == ErrorCode::Unauthorized => return Err(error),
                Err(error) if error.code == ErrorCode::Forbidden => {
                    kept.clear();
                    break;
                }
                Err(_) => {}
            }
        }
        facts.write().names_checked = Some(now);
    }
    names.extend(kept.clone());
    facts.write().offline_names = kept;
    Ok(names)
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
