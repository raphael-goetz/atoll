//! A case and the exact subject revision are required for every issue.
//! Opening a case and issuing a sanction are separate, reviewed decisions.
use std::{collections::BTreeSet, time::Duration};

use atoll_types::{
    ApiError, CaseId, ErrorCode, Timestamp,
    moderation::{Explanation, SanctionId, SanctionKind, SanctionScope},
    players::{PlayerRef, SessionEpoch},
    sanctions::{Issue, SanctionPage},
};
use atoll_ui::{Button, ButtonVariant, Choice, Select, TextField, page::Ago};
use dioxus::prelude::*;
use serde_json::json;

use super::{Change, Roster, Workspace, offers};
use crate::{
    instances::{Proposal, read},
    support::{Workload, timeline::Decision},
};

pub(crate) const LENGTHS: [(&str, &str); 5] = [
    ("600", "10 minutes"),
    ("3600", "1 hour"),
    ("86400", "1 day"),
    ("604800", "7 days"),
    ("forever", "For ever"),
];

pub(crate) fn expiry(at: Timestamp, length: &str) -> Option<Timestamp> {
    LENGTHS.iter().find(|(value, _)| *value == length)?;
    at.checked_add(Duration::from_secs(length.parse().ok()?))
}

#[derive(Clone, PartialEq)]
pub(crate) struct Past {
    pub id: SanctionId,
    pub case: CaseId,
    pub at: Timestamp,
    pub action: &'static str,
    pub reason: String,
    pub status: String,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Record {
    pub revision: u64,
    pub past: Vec<Past>,
}

fn action(kind: &SanctionKind) -> &'static str {
    match kind {
        SanctionKind::Warn => "Warned",
        SanctionKind::Kick { .. } => "Kicked",
        SanctionKind::Mute { .. } => "Muted",
        SanctionKind::Ban => "Banned",
        SanctionKind::Confine { .. } => "Confined",
    }
}

async fn load(client: &atoll_client::Client, subject: PlayerRef) -> Result<Record, ApiError> {
    let mut revision = None;
    let mut past = Vec::new();
    let mut after = 0;
    let conflict = || {
        ApiError::new(
            ErrorCode::Conflict,
            "The sanction history changed. Reload it.",
        )
    };
    loop {
        let page: SanctionPage = read(
            client,
            "sanction.list",
            &json!({"subject":subject,"after":after}),
        )
        .await?;
        let current = page.subject_revision.ok_or_else(conflict)?;
        if revision.replace(current).is_some_and(|old| old != current) {
            return Err(conflict());
        }
        for item in page.items {
            let terms = item.original;
            let latest = item.adjustments.last();
            let until = latest.map_or(terms.expires_at, |change| change.expires_at);
            let status = if latest.is_some() && until.is_none() {
                "lifted"
            } else if matches!(terms.kind, SanctionKind::Warn | SanctionKind::Kick { .. }) {
                "one time"
            } else if terms.starts_at > Timestamp::now() {
                "scheduled"
            } else if until.is_some_and(|end| end <= Timestamp::now()) {
                "expired"
            } else if until.is_none() {
                "permanent"
            } else {
                "active"
            };
            past.push(Past {
                id: terms.id,
                case: item.case_id,
                at: item.issuance.decided_at,
                action: action(&terms.kind),
                status: status.into(),
                reason: item.issuance.reason,
            });
        }
        let Some(next) = page.next_after else {
            past.reverse();
            return Ok(Record {
                revision: current,
                past,
            });
        };
        if next <= after {
            return Err(conflict());
        }
        after = next;
    }
}

pub(crate) fn use_record(
    subject: PlayerRef,
) -> (
    Resource<Result<Option<Record>, ApiError>>,
    super::refresh::Delay,
) {
    let workspace = use_context::<Workspace>();
    let changes = use_context::<Workload>().changes;
    let allowed = super::use_allowed("sanction.list");
    super::refresh::use_kept(move || async move {
        changes();
        if !allowed() {
            return Ok(None);
        }
        load(&(workspace.client)(), subject).await.map(Some)
    })
}

fn kind(action: &str, epoch: Option<SessionEpoch>) -> Option<SanctionKind> {
    match action {
        "kick" => Some(SanctionKind::Kick { epoch: epoch? }),
        "mute" => Some(SanctionKind::Mute {
            channels: BTreeSet::from(["public".into()]),
        }),
        "ban" => Some(SanctionKind::Ban),
        "warn" => Some(SanctionKind::Warn),
        _ => None,
    }
}

#[component]
pub(crate) fn SanctionForm(
    action: Option<Signal<String>>,
    subject: PlayerRef,
    name: String,
    case: Option<CaseId>,
    report: Option<Decision>,
    record: Record,
    prefix: String,
) -> Element {
    let workspace = use_context::<Workspace>();
    let roster = use_context::<Roster>();
    let mut changes = use_context::<Workload>().changes;
    let local_action = use_signal(|| "mute".to_owned());
    let mut action = action.unwrap_or(local_action);
    let mut length = use_signal(|| "600".to_owned());
    let mut reason = use_signal(String::new);
    let mut opened = use_signal(|| None::<CaseId>);
    let mut draft = use_signal(|| None::<(Proposal, String, Option<Decision>)>);
    let mut saved = use_signal(|| None::<String>);
    let id = opened().or(case);
    let epoch = roster
        .entry(subject)
        .and_then(|p| p.session)
        .map(|s| s.epoch);
    let selected = kind(&action(), epoch);
    let timed = matches!(action().as_str(), "mute" | "ban");
    let mut options = vec![
        Choice::new("mute", "Mute public chat"),
        Choice::new("ban", "Ban"),
        Choice::new("warn", "Warn"),
    ];
    if epoch.is_some() {
        options.insert(0, Choice::new("kick", "Kick"));
    }
    let must_open = id.is_none();
    let available = !must_open || offers(&workspace.catalog.read(), "moderation.case.open");
    let disabled = !workspace.connected()
        || !available
        || selected.is_none()
        || reason().trim().is_empty()
        || reason().trim().chars().count() > 256
        || draft.read().is_some();
    let prepare = move |_| {
        if disabled {
            return;
        }
        let Some(kind) = selected.clone() else { return };
        let mut scope = workspace.scope();
        scope.target.clone_from(&name);
        let reason = reason().trim().to_owned();
        let Some(case_id) = id else {
            draft.set(Some((Proposal {
                title: "Record the report".into(), operation: "moderation.case.open",
                input: json!({"subject":subject,"reason":reason}), scope, destructive: false,
            }, format!("Record a report about {name}. You will review the sanction separately. Reason: {reason}"), None)));
            return;
        };
        let starts_at = Timestamp::now();
        let expires_at = if timed {
            expiry(starts_at, &length())
        } else {
            None
        };
        if timed && expires_at.is_none() && length() != "forever" {
            return;
        }
        let length_text = if timed {
            LENGTHS
                .iter()
                .find(|(key, _)| *key == length())
                .map_or("", |(_, label)| *label)
        } else {
            "one time"
        };
        let title = match action().as_str() {
            "mute" => "Mute public chat",
            "ban" => "Ban",
            "kick" => "Kick",
            _ => "Warn",
        };
        let issue = Issue {
            subject,
            expected_revision: record.revision,
            case_id,
            reason: reason.clone(),
            address: None,
            kind,
            scope: SanctionScope::Network,
            explanation: Explanation::plain(&reason),
            starts_at,
            expires_at,
        };
        let explanation =
            format!("{title} · {name} · {length_text}. The player will see “{reason}”.");
        let (title, explanation) = if let Some(decision) = report {
            let take = if decision.needs_claim() {
                "Claim this report."
            } else {
                "Check that you own this report."
            };
            (
                format!("{title} and close report"),
                format!(
                    "{take} {explanation} Close the report with this sanction and the same reason."
                ),
            )
        } else {
            (title.to_owned(), explanation)
        };
        draft.set(Some((
            Proposal {
                title,
                operation: "sanction.issue",
                input: json!(issue),
                scope,
                destructive: true,
            },
            explanation,
            report,
        )));
    };
    rsx! {
        section { class: "ui-stack players-action", aria_label: "Sanction",
            Select { id: "{prefix}-kind", label: "Action", value: action(), options, on_select: move |v| action.set(v) }
            if timed {
                Select { id: "{prefix}-length", label: "Length", value: length(),
                    options: LENGTHS.map(|(v,label)| Choice::new(v,label)).to_vec(), on_select: move |v| length.set(v) }
            }
            TextField { id: "{prefix}-reason", label: "Reason shown to the player", value: reason(),
                max_length: 256, hint: "Applies across this network.", on_edit: move |v| reason.set(v) }
            if must_open {
                p { class: "ui-caption",
                    if available { "Record a report first. You can review the sanction separately." }
                    else { "Ask a moderator to open a report first." }
                }
            }
            if action() == "kick" && epoch.is_none() {
                p { role: "alert", "This player is no longer online. Choose another action." }
            }
            Button { id: "{prefix}-review", label: if must_open { "Review report" } else { "Review sanction" },
                variant: ButtonVariant::Secondary, disabled, on_press: prepare }
            if let Some(message) = saved() { p { role: "status", "{message}" } }
            if let Some((proposal, explanation, report)) = draft() {
                Change { proposal, explanation, report, on_close: move |_| draft.set(None),
                    on_applied: move |receipt: serde_json::Value| {
                        if must_open {
                            opened.set(receipt["case_id"].as_str().and_then(|v| v.parse().ok()));
                            saved.set(Some("Report saved. Check the action and reason before continuing.".into()));
                        } else {
                            reason.set(String::new());
                            saved.set(Some("Sanction recorded. You can review the outcome in Reports.".into()));
                        }
                        changes += 1;
                    } }
            }
            h4 { "Earlier sanctions" }
            if record.past.is_empty() { p { "No earlier sanctions." } }
            for past in record.past {
                p { key: "{past.id}", strong { "{past.action}" } " · {past.status} · " Ago { at: past.at.to_string() }
                    br {} "{past.reason}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_current_epoch_can_be_kicked_and_only_explicit_lengths_are_offered() {
        let epoch = SessionEpoch::generate();
        assert_eq!(kind("kick", None), None);
        assert_eq!(
            kind("kick", Some(epoch)),
            Some(SanctionKind::Kick { epoch })
        );
        let now = Timestamp::now();
        for (index, seconds) in [600, 3600, 86400, 604800].into_iter().enumerate() {
            assert_eq!(
                expiry(now, LENGTHS[index].0).unwrap().duration_since(now),
                Some(Duration::from_secs(seconds))
            );
        }
        assert!(expiry(now, "forever").is_none());
        assert!(expiry(now, "30").is_none());
    }
}
