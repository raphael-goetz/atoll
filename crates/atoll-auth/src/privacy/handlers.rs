use atoll_ops::{audit::AuditRow, privacy::Grounds};
use atoll_store::{ReadTransaction, WriteTx};
use atoll_types::{ApiError, Timestamp};
use serde_json::{Value, json};

use super::{Disposition, Retention, Source, Target, files, retention::days, unavailable};
use crate::{
    accounts, agent, audit,
    players::{self, privacy::PrivacyRegistry},
};

// The data owner selects matching records. Limit fields again at the archive
// boundary so a new field on an internal projection is private by default.
fn project(row: &mut Value, fields: &[&str]) -> Result<(), ApiError> {
    row.as_object_mut()
        .ok_or_else(unavailable)?
        .retain(|field, _| fields.contains(&field.as_str()));
    Ok(())
}

pub(super) fn project_rows(mut rows: Value, fields: &[&str]) -> Result<Value, ApiError> {
    for row in rows.as_array_mut().ok_or_else(unavailable)? {
        project(row, fields)?;
    }
    Ok(rows)
}

pub(super) fn builtins() -> Vec<Source> {
    vec![
        // Winners are matched by name, so erase results before the profile.
        super::results::source(),
        Source {
            name: "players",
            tables: players::PLAYER_TABLES,
            discover: |tx, who| {
                Ok(!PrivacyRegistry::default()
                    .discover(tx, who.subject)?
                    .is_empty())
            },
            export: |tx, who, limits| {
                Ok(Some(json!(PrivacyRegistry::default().export_since(
                    tx,
                    who.subject,
                    limits.cutoff(limits.policy.history)?,
                    limits.now
                )?)))
            },
            redact: |_, mut sections| {
                // Nested redaction is performed by each player table's owner.
                project(
                    &mut sections,
                    &[
                        "players.profiles",
                        "players.sessions",
                        "players.links",
                        "players.pending",
                    ],
                )?;
                Ok(sections)
            },
            erase: |tx, who, _, _| PrivacyRegistry::default().erase(tx, who.subject),
            preview: |tx, limits| {
                players::privacy::preview(tx, limits.cutoff(limits.policy.history)?, limits.now)
            },
            retain: |tx, limits| {
                players::privacy::retain(tx, limits.cutoff(limits.policy.history)?, limits.now)
            },
        },
        Source {
            name: "accounts",
            tables: accounts::privacy::TABLES,
            discover: |tx, who| match who.account {
                None => Ok(false),
                Some(id) => Ok(tx.get(accounts::ACCOUNTS, &id)?.is_some()),
            },
            export: |tx, who, limits| match who.account {
                None => Ok(None),
                Some(id) => accounts::privacy::export(tx, id, limits.now),
            },
            redact: |_, mut account| {
                project(
                    &mut account,
                    &[
                        "handle",
                        "display_name",
                        "state",
                        "created_at",
                        "last_login",
                        "sessions",
                    ],
                )?;
                account["sessions"] = project_rows(
                    account["sessions"].take(),
                    &["created_at", "last_used", "expires_at"],
                )?;
                Ok(account)
            },
            erase: |tx, who, _, _| {
                if let Some(id) = who.account {
                    accounts::privacy::erase(tx, id)?;
                }
                Ok(())
            },
            preview: |tx, limits| accounts::privacy::preview(tx, limits.now),
            retain: |tx, limits| accounts::privacy::retain(tx, limits.now),
        },
        Source {
            name: "delegations",
            tables: agent::privacy::TABLES,
            discover: |tx, who| match who.account {
                None => Ok(false),
                Some(id) => agent::privacy::discover(tx, id),
            },
            export: |tx, who, limits| match who.account {
                None => Ok(None),
                Some(id) => agent::privacy::export(tx, id, limits.now),
            },
            redact: |_, rows| {
                project_rows(
                    rows,
                    &[
                        "created_at",
                        "last_used",
                        "expires_at",
                        "kind",
                        "capabilities",
                    ],
                )
            },
            erase: |tx, who, _, _| {
                if let Some(id) = who.account {
                    agent::privacy::erase(tx, id)?;
                }
                Ok(())
            },
            preview: |tx, limits| agent::privacy::preview(tx, limits.now),
            retain: |tx, limits| agent::privacy::retain(tx, limits.now),
        },
        audit_source(),
        // Only the case owner can associate the open index with a subject.
        // Closing the case removes that index entry in the same transaction.
        // Numeric buckets, sketches and event receipts have no player key.
        Source {
            name: "insights",
            tables: atoll_store::insights::TABLES,
            discover: |_, _| Ok(false),
            export: |_, _, _| Ok(None),
            redact: |_, _| Ok(Value::Null),
            erase: |_, _, _, _| Ok(()),
            preview: |tx, limits| {
                Ok(atoll_store::insights::expired(
                    tx,
                    limits.now,
                    limits.policy.history,
                )?)
            },
            retain: |tx, limits| {
                Ok(atoll_store::insights::retain(
                    tx,
                    limits.now,
                    limits.policy.history,
                )?)
            },
        },
        super::sanctions::source(),
        // Annotations name their case's subject, so erase them before the case.
        super::integrations::annotations(),
        super::cases::source(),
        super::appeals::source(),
        super::support::source(),
        super::chat::source(),
        Source {
            name: "social",
            tables: atoll_social::privacy::TABLES,
            discover: |tx, who| {
                atoll_social::privacy::discover(tx, who.subject.network, who.reference)
            },
            export: |tx, who, limits| {
                atoll_social::privacy::export(tx, who.subject.network, who.reference, limits.now)
            },
            redact: |_, mut data| {
                project(
                    &mut data,
                    &[
                        "preferences",
                        "friends",
                        "blocked",
                        "incoming",
                        "outgoing",
                        "party",
                        "invites",
                    ],
                )?;
                Ok(data)
            },
            erase: |tx, who, _, _| {
                atoll_social::privacy::erase(tx, who.subject.network, who.reference)
            },
            preview: |tx, limits| atoll_social::privacy::preview(tx, limits.now),
            retain: |tx, limits| atoll_social::privacy::retain(tx, limits.now),
        },
        Source {
            name: "kraken",
            tables: atoll_kraken::privacy::TABLES,
            discover: |tx, who| match who.account {
                None => Ok(false),
                Some(id) => Ok(atoll_kraken::privacy::discover(tx, id)?),
            },
            export: |tx, who, limits| {
                let Some(id) = who.account else {
                    return Ok(None);
                };
                let rows =
                    atoll_kraken::privacy::export(tx, id, limits.cutoff(limits.policy.audit)?)?;
                Ok((!rows.is_empty()).then(|| json!(rows)))
            },
            redact: |_, rows| project_rows(rows, &["draft", "role", "at", "release"]),
            erase: |tx, who, _, _| {
                if let Some(id) = who.account {
                    atoll_kraken::privacy::erase(tx, id)?;
                }
                Ok(())
            },
            preview: |tx, limits| {
                Ok(atoll_kraken::privacy::preview(
                    tx,
                    limits.cutoff(limits.policy.audit)?,
                )?)
            },
            retain: |tx, limits| {
                Ok(atoll_kraken::privacy::retain(
                    tx,
                    limits.cutoff(limits.policy.audit)?,
                )?)
            },
        },
        files::source(),
        super::edits::source(),
        Source {
            name: "operations",
            tables: atoll_ops::privacy::DERIVED_TABLES,
            discover: |tx, who| atoll_ops::privacy::has_activity(tx, who.reference, who.account),
            export: |tx, who, limits| {
                let rows = atoll_ops::privacy::job_history(
                    tx,
                    who.reference,
                    who.account,
                    limits.cutoff(limits.policy.history)?,
                )?;
                Ok((!rows.is_empty()).then_some(Value::Array(rows)))
            },
            redact: |_, rows| {
                project_rows(rows, &["operation", "submitted_at", "updated_at", "state"])
            },
            erase: |tx, who, _, job| {
                atoll_ops::privacy::erase_derived(tx, who.reference, who.account, job)
            },
            preview: |tx, limits| atoll_ops::privacy::expired_derived(tx, limits.now),
            retain: |tx, limits| atoll_ops::privacy::prune_derived(tx, limits.now),
        },
    ]
}

fn relevant(row: &AuditRow, who: Target) -> bool {
    let matches = |id: &str| {
        who.account.is_some_and(|a| a.to_string() == id) || who.reference.to_string() == id
    };
    matches(&row.actor)
        || matches(&row.target)
        || row.metadata.approved_by.as_deref().is_some_and(matches)
}

fn expired(tx: &impl ReadTransaction, limits: &Retention) -> Result<Vec<u64>, ApiError> {
    let cutoff = limits.cutoff(limits.policy.audit)?;
    let mut keys = Vec::new();
    tx.visit(audit::ROWS, |sequence, row| {
        let eligible = match limits.disposition("audit", &sequence)? {
            Disposition::Purge => true,
            Disposition::Protected => false,
            Disposition::Ordinary => row.value.timestamp <= cutoff,
        };
        if eligible {
            keys.push(sequence);
        }
        Ok(())
    })?;
    keys.sort_unstable();
    Ok(keys)
}

fn erase_audit(tx: &mut WriteTx, who: Target, limits: &Retention) -> Result<(), ApiError> {
    let mut matches: Vec<(u64, Timestamp)> = Vec::new();
    tx.visit(audit::ROWS, |sequence, row| {
        if relevant(&row.value, who) {
            matches.push((sequence, row.value.timestamp));
        }
        Ok(())
    })?;
    for (sequence, timestamp) in matches {
        let status = limits.disposition("audit", &sequence)?;
        if status == Disposition::Protected {
            continue;
        }
        let end = timestamp
            .checked_add(days(limits.policy.audit))
            .ok_or_else(unavailable)?;
        if end <= limits.now || status == Disposition::Purge {
            audit::remove(tx, sequence)?;
        } else {
            // Do not rewrite an append-only event or silently keep it forever.
            let review = end.min(limits.now.checked_add(days(30)).ok_or_else(unavailable)?);
            limits.protect(
                tx,
                "audit",
                &sequence,
                Grounds::SecurityAudit,
                review,
                Some(end),
            )?;
        }
    }
    Ok(())
}

fn audit_source() -> Source {
    Source {
        name: "audit",
        tables: &[audit::ROWS.name],
        discover: |tx, who| {
            let mut found = false;
            tx.visit(audit::ROWS, |_, row| {
                found |= relevant(&row.value, who);
                Ok(())
            })?;
            Ok(found)
        },
        export: |tx, who, limits| {
            let mut rows = Vec::new();
            let cutoff = limits.cutoff(limits.policy.audit)?;
            tx.visit(audit::ROWS, |_, row| {
                if row.value.timestamp > cutoff && relevant(&row.value, who) {
                    rows.push(json!(row.value));
                }
                Ok(())
            })?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        // A subject access report cannot be used to enumerate other actors,
        // targets, approving staff, sessions, delegations or internal scopes.
        redact: |_, rows| project_rows(rows, &["operation", "timestamp", "outcome"]),
        erase: |tx, who, limits, _| erase_audit(tx, who, limits),
        preview: |tx, limits| Ok(expired(tx, limits)?.len()),
        retain: |tx, limits| {
            let keys = expired(tx, limits)?;
            for &key in &keys {
                audit::remove(tx, key)?;
            }
            Ok(keys.len())
        },
    }
}
