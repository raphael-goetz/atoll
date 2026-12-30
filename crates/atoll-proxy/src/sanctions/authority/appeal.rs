//! In-game `/appeal`. The proxy consumes the command before the sanction
//! gate, so a muted or confined player can still appeal. The authority
//! resolves the player from the live session, never from the command.

use atoll_moderation::appeals::{self, Outcome, Standing, Via};
use atoll_ops::{
    Applied, AuditSink, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome as Audited},
};
use atoll_store::{Storage, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, OperationId, PlayerId, Timestamp, moderation::SanctionId,
    players::SessionEpoch,
};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::{Host, UNAVAILABLE, owner};

/// One parsed `/appeal` command.
#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Appeal {
    /// Show own sanctions and appeal outcomes.
    Status,
    /// Appeal the named sanction, or the newest appealable one.
    File {
        sanction: Option<SanctionId>,
        statement: String,
    },
}

const USAGE: &str = "Use /appeal <reason>, /appeal <sanction> <reason> or /appeal status";

/// Recognize `/appeal`. Other commands return `None`.
pub(crate) fn parse(command: &str) -> Option<Result<Appeal, &'static str>> {
    let command = command.trim_start().trim_start_matches('/');
    let (verb, rest) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    if !verb.eq_ignore_ascii_case("appeal") {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return Some(Err(USAGE));
    }
    if rest.eq_ignore_ascii_case("status") {
        return Some(Ok(Appeal::Status));
    }
    let (first, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    Some(Ok(match first.parse::<SanctionId>() {
        Ok(_) if tail.trim().is_empty() => return Some(Err(USAGE)),
        Ok(id) => Appeal::File {
            sanction: Some(id),
            statement: tail.trim().into(),
        },
        Err(_) => Appeal::File {
            sanction: None,
            statement: rest.into(),
        },
    }))
}

fn label(standing: &Standing) -> String {
    let state = if standing.active {
        "active"
    } else {
        "inactive"
    };
    let appeal = match standing.appeals.last() {
        None if standing.appealable => "no appeal yet".to_string(),
        None => "not appealable".to_string(),
        Some(appeal) => match (appeal.outcome, &appeal.response) {
            (None, _) => "appeal pending".into(),
            (Some(outcome), response) => format!(
                "appeal {}: {}",
                match outcome {
                    Outcome::Uphold => "upheld",
                    Outcome::Reduce { .. } => "reduced",
                    Outcome::Lift => "lifted",
                },
                response.as_deref().unwrap_or_default()
            ),
        },
    };
    format!("Sanction {} ({state}): {appeal}", standing.sanction)
}

impl Host {
    pub(super) fn appeal(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
        command: Appeal,
    ) -> Result<String, StatusCode> {
        // Fence replacement logins until the appeal and its audit commit.
        let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
        let session = owner(sessions.get(&player), proxy, epoch)?;
        if let Some(cluster) = &self.cluster {
            cluster.check(proxy, player, epoch)?;
        }
        let subject = self.reference(session)?;
        let now = Timestamp::now();
        let (sanction, statement) = match command {
            Appeal::Status => {
                let standing = self
                    .store
                    .read(|tx| Ok(appeals::standing(tx, self.network, subject, now)?))
                    .map_err(|_| UNAVAILABLE)?;
                if standing.is_empty() {
                    return Ok("You have no sanctions.".into());
                }
                let lines: Vec<_> = standing.iter().take(5).map(label).collect();
                return Ok(lines.join("\n"));
            }
            Appeal::File {
                sanction,
                statement,
            } => (sanction, statement),
        };
        let result = self.store.write(|tx| {
            let target = match sanction {
                Some(id) => id,
                None => appeals::standing(tx, self.network, subject, now)?
                    .into_iter()
                    .find(|s| s.active && s.appealable)
                    .map(|s| s.sanction)
                    .ok_or_else(|| {
                        ApiError::new(ErrorCode::NotFound, "You have no active sanction to appeal")
                    })?,
            };
            let filed = appeals::file(
                tx,
                self.network,
                subject,
                target,
                &statement,
                Via::Game,
                now,
            )?;
            let event = Applied {
                id: OperationId::generate(),
                operation: "moderation.appeal.file".into(),
                scope: format!("network:{}", self.network),
                subject: Some(subject.to_string()),
                request_id: OperationId::generate(),
            };
            atoll_auth::AuditLog.access(
                tx,
                AuditRow {
                    actor: proxy.to_string(),
                    kind: PrincipalKind::Server,
                    delegation: None,
                    operation: event.operation.clone(),
                    scope: event.scope.clone(),
                    target: appeals::audit_reference(filed.id),
                    request_id: event.request_id,
                    timestamp: now,
                    outcome: Audited::Success,
                    metadata: AuditMetadata {
                        risk: Some(Risk::Write),
                        ..Default::default()
                    },
                },
            )?;
            tx.append(Applied::TOPIC, event)?;
            Ok(filed)
        });
        Ok(match result {
            Ok(filed) => format!(
                "Appeal received for sanction {}. A staff member who did not issue it will review it. Use /appeal status to follow it.",
                filed.sanction
            ),
            Err(atoll_store::Error::Rejected(error))
                if matches!(
                    error.code,
                    ErrorCode::InvalidInput
                        | ErrorCode::Conflict
                        | ErrorCode::RateLimited
                        | ErrorCode::NotFound
                ) =>
            {
                format!("Appeal not accepted: {}", error.message)
            }
            Err(_) => "Appeal not accepted. Try again later.".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appeal_commands_parse_with_and_without_a_sanction() {
        let id = SanctionId::generate();
        assert_eq!(parse("say hi"), None);
        assert_eq!(parse("/appeal"), Some(Err(USAGE)));
        assert_eq!(parse("appeal status"), Some(Ok(Appeal::Status)));
        assert_eq!(
            parse("/appeal I was not cheating"),
            Some(Ok(Appeal::File {
                sanction: None,
                statement: "I was not cheating".into()
            }))
        );
        assert_eq!(
            parse(&format!("/APPEAL {id} wrong player")),
            Some(Ok(Appeal::File {
                sanction: Some(id),
                statement: "wrong player".into()
            }))
        );
        assert_eq!(parse(&format!("appeal {id}")), Some(Err(USAGE)));
    }
}
