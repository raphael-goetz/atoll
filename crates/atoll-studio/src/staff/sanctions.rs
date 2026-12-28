//! A case and the exact subject revision are required for every issue.
//! Opening a case and issuing a sanction are separate, reviewed decisions.
use crate::staff::history::When;
use std::{collections::BTreeSet, time::Duration};

use atoll_types::{
    ApiError, CaseId, ErrorCode, Timestamp,
    moderation::{Explanation, SanctionId, SanctionKind, SanctionScope},
    players::{PlayerRef, SessionEpoch},
    sanctions::SanctionPage,
};
use atoll_ui::{Button, ButtonVariant, Choice, Select, TextField};
use dioxus::prelude::*;
use serde_json::{Value, json};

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

pub(crate) fn seconds(length: &str) -> Option<u64> {
    LENGTHS.iter().find(|(value, _)| *value == length)?;
    length.parse().ok()
}

pub(crate) fn issue_input(
    subject: PlayerRef,
    revision: u64,
    case: CaseId,
    reason: &str,
    kind: SanctionKind,
    duration: Option<u64>,
) -> Value {
    json!({
        "subject": subject,
        "expected_revision": revision,
        "case_id": case,
        "reason": reason,
        "address": null,
        "kind": kind,
        "scope": SanctionScope::Network,
        "explanation": Explanation::plain(reason),
        "duration_seconds": duration
    })
}

/// Older servers require absolute times. Translate only before planning,
/// never after approval, and retain the exact input the server accepted.
fn legacy_input(operation: &str, input: &Value, now: Timestamp) -> Option<Value> {
    let mut legacy = input.clone();
    let terms = match operation {
        "sanction.issue" => &mut legacy,
        "moderation.appeal.decide" => legacy.pointer_mut("/outcome/reduce")?,
        _ => return None,
    };
    let duration = terms.as_object_mut()?.remove("duration_seconds")?;
    if operation == "sanction.issue" {
        terms["starts_at"] = json!(now);
    }
    terms["expires_at"] = if duration.is_null() && operation == "sanction.issue" {
        Value::Null
    } else {
        json!(now.checked_add(Duration::from_secs(duration.as_u64()?))?)
    };
    Some(legacy)
}

pub(crate) async fn plan(
    client: &atoll_client::Client,
    operation: &str,
    input: Value,
    supports_duration: bool,
) -> Result<(atoll_types::Plan, Value), ApiError> {
    match client.plan(operation, &input).await {
        Ok(plan) => Ok((plan, input)),
        Err(error) if error.code == ErrorCode::InvalidInput && !supports_duration => {
            let Some(legacy) = legacy_input(operation, &input, Timestamp::now()) else {
                return Err(error);
            };
            let plan = client.plan(operation, &legacy).await?;
            Ok((plan, legacy))
        }
        Err(error) => Err(error),
    }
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

pub(crate) fn use_record(subject: PlayerRef) -> crate::live::reads::Read<Option<Record>> {
    let workspace = use_context::<Workspace>();
    let changes = use_context::<Workload>().changes;
    let allowed = super::use_allowed("sanction.list");
    crate::live::reads::use_kept(move || async move {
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

/// Who has a name now, with their live session.
#[derive(Clone, serde::Deserialize)]
struct Found {
    reference: PlayerRef,
    session: Option<SessionEpoch>,
}

impl Found {
    // The name may belong to somebody else by now.
    fn epoch(&self, subject: PlayerRef) -> Option<SessionEpoch> {
        self.session.filter(|_| self.reference == subject)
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
    let listed = roster
        .entry(subject)
        .and_then(|p| p.session)
        .map(|s| s.epoch);
    // The directory leaves a hidden person out, also for those who may act.
    let unlisted = use_resource(use_reactive(
        (&name, &listed.is_none()),
        move |(name, away)| async move {
            if !away {
                return None;
            }
            let input = json!({"name":name, "session":true});
            read::<Found>(&(workspace.client)(), "player.lookup", &input)
                .await
                .ok()
        },
    ));
    let epoch = listed.or_else(|| unlisted.read().as_ref()?.as_ref()?.epoch(subject));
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
        let duration = if timed { seconds(&length()) } else { None };
        if timed && duration.is_none() && length() != "forever" {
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
        let issue = issue_input(subject, record.revision, case_id, &reason, kind, duration);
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
                input: issue,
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
            Button { id: "{prefix}-review", label: if must_open { "Review report" } else { "Next" },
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
                            saved.set(Some("Sanction recorded. You can review the outcome in Inbox.".into()));
                        }
                        changes += 1;
                    } }
            }
            h4 { "Earlier sanctions" }
            if record.past.is_empty() { p { "No earlier sanctions." } }
            for past in record.past {
                p { key: "{past.id}", strong { "{past.action}" } " · {past.status} · " When { at: past.at.to_string() }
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
        for (index, expected) in [600, 3600, 86400, 604800].into_iter().enumerate() {
            assert_eq!(seconds(LENGTHS[index].0), Some(expected));
        }
        assert!(seconds("forever").is_none());
        assert!(seconds("30").is_none());
    }

    #[test]
    fn a_kick_reaches_a_hidden_person_but_never_the_next_owner_of_the_name() {
        let subject = PlayerRef::generate();
        let epoch = SessionEpoch::generate();
        let found: Found =
            serde_json::from_value(json!({"reference":subject, "session":epoch})).unwrap();
        assert_eq!(found.epoch(subject), Some(epoch));
        assert_eq!(found.epoch(PlayerRef::generate()), None);
        let away: Found =
            serde_json::from_value(json!({"reference":subject, "session":null})).unwrap();
        assert_eq!(away.epoch(subject), None);
    }

    #[test]
    fn only_a_legacy_plan_gets_absolute_times() {
        let at = Timestamp::now();
        let end = at.checked_add(Duration::from_secs(600)).unwrap();
        let requested = json!({"duration_seconds":600,"kind":"ban"});
        assert_eq!(
            legacy_input("sanction.issue", &requested, at).unwrap(),
            json!({"kind":"ban","starts_at":at,"expires_at":end})
        );
        assert_eq!(requested, json!({"duration_seconds":600,"kind":"ban"}));
        assert_eq!(
            legacy_input("sanction.issue", &json!({"duration_seconds":null}), at).unwrap(),
            json!({"starts_at":at,"expires_at":null})
        );
        let reduction = json!({"outcome":{"reduce":{"duration_seconds":600}}});
        assert_eq!(
            legacy_input("moderation.appeal.decide", &reduction, at).unwrap(),
            json!({"outcome":{"reduce":{"expires_at":end}}})
        );
        assert!(legacy_input("moderation.case.resolve", &requested, at).is_none());
        assert!(
            legacy_input("sanction.issue", &json!({"duration_seconds":"unknown"}), at).is_none()
        );
    }
}
