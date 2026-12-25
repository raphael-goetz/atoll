//! In-game `/support` and the queue of staff replies. The authority resolves
//! the player from the live session, never from the command. It hands each
//! proxy the replies for its own players, and a reply leaves the queue only
//! when that proxy reports that it wrote the line to the connection.

use atoll_moderation::support::{self, PlayerMessage, PlayerTicket, Start, Via};
use atoll_ops::{
    AuditSink, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
};
use atoll_store::{EventStream, Storage};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, OperationId, PlayerId, TicketId, Timestamp,
    players::{PlayerRef, SessionEpoch},
};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::{
    task::spawn_blocking,
    time::{Duration, timeout},
};

use super::{Host, UNAVAILABLE, owner, status};

/// Messages shown by `/support` without text, unless unread ones lie further
/// back.
const RECENT: u64 = 5;
/// Replies handed out for one player at a time.
const BATCH: usize = 5;

/// What became of a `/support` command.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Sent(Start),
    Status(PlayerRef, Option<PlayerTicket>),
    Refused(ErrorCode),
    /// Too many messages without a staff reply.
    Unanswered,
}

/// Replies that wait for a player on the asking proxy, in order.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Queued {
    pub player: PlayerId,
    pub epoch: SessionEpoch,
    pub reader: PlayerRef,
    pub ticket: TicketId,
    pub messages: Vec<PlayerMessage>,
}

/// Messages up to `seq` were written to the player's connection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Shown {
    pub reader: PlayerRef,
    pub ticket: TicketId,
    pub seq: u64,
    /// The player asked for them.
    pub read: bool,
}

/// Recognize `/support` and return its text. Other commands return `None`.
pub(crate) fn parse(command: &str) -> Option<Option<String>> {
    let command = command.trim_start().trim_start_matches('/');
    let (verb, rest) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let rest = rest.trim();
    verb.eq_ignore_ascii_case("support")
        .then(|| (!rest.is_empty()).then(|| rest.to_owned()))
}

/// Wake when a conversation changes. Logins and moves are found by the
/// timeout, which bounds how long a waiting reply stays unseen after them.
pub(super) async fn wait(host: &Host) -> Result<(), StatusCode> {
    let store = host.store.clone();
    let tail = spawn_blocking(move || store.read(atoll_store::ReadTransaction::outbox_tail))
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?;
    let mut changes = host.store.subscribe_from(tail);
    let network = serde_json::json!(host.network);
    let changed = async {
        loop {
            let event = changes
                .recv()
                .await
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)?;
            if event.topic == support::TOPIC && event.payload["network"] == network {
                return Ok(());
            }
        }
    };
    timeout(Duration::from_secs(1), changed)
        .await
        .unwrap_or(Ok(()))
}

impl Host {
    pub(super) fn support(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
        key: OperationId,
        body: Option<String>,
    ) -> Result<Answer, StatusCode> {
        // Fence replacement logins until the message and its audit commit.
        let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
        let session = owner(sessions.get(&player), proxy, epoch)?;
        if let Some(cluster) = &self.cluster {
            cluster.check(proxy, player, epoch)?;
        }
        let subject = self.reference(session)?;
        let now = Timestamp::now();
        let Some(body) = body else {
            // The proxy reports what it showed. Reading marks nothing.
            let ticket = self
                .store
                .read(|tx| Ok(support::mine(tx, self.network, subject, RECENT, now)?))
                .map_err(|_| UNAVAILABLE)?;
            return Ok(Answer::Status(subject, ticket));
        };
        let result = self.store.write(|tx| {
            let sent = support::send(tx, self.network, subject, key, &body, Via::Game, now)?;
            atoll_auth::AuditLog.access(
                tx,
                AuditRow {
                    actor: proxy.to_string(),
                    kind: PrincipalKind::Server,
                    delegation: None,
                    operation: "support.send".into(),
                    scope: format!("network:{}", self.network),
                    target: support::audit_reference(sent.ticket),
                    request_id: OperationId::generate(),
                    timestamp: now,
                    outcome: Outcome::Success,
                    metadata: AuditMetadata {
                        risk: Some(Risk::Write),
                        ..Default::default()
                    },
                },
            )?;
            Ok(sent.start)
        });
        match result {
            Ok(start) => Ok(Answer::Sent(start)),
            Err(atoll_store::Error::Rejected(error))
                if matches!(error.code, ErrorCode::InvalidInput | ErrorCode::RateLimited) =>
            {
                Ok(Answer::Refused(error.code))
            }
            // The only conflict a player's message can meet.
            Err(atoll_store::Error::Rejected(error)) if error.code == ErrorCode::Conflict => {
                Ok(Answer::Unanswered)
            }
            Err(_) => Err(UNAVAILABLE),
        }
    }

    /// Whether this session's player may have missed a staff reply.
    pub(super) fn support_unread(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
    ) -> Result<bool, StatusCode> {
        let subject = {
            let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
            self.reference(owner(sessions.get(&player), proxy, epoch)?)?
        };
        self.store
            .read(|tx| Ok(support::unread(tx, self.network, subject)?))
            .map_err(|_| UNAVAILABLE)
    }

    pub(super) fn support_queue(&self, proxy: InstanceId) -> Result<Vec<Queued>, StatusCode> {
        let waiting = self
            .store
            .read(|tx| Ok(support::pending(tx, self.network)?))
            .map_err(|_| UNAVAILABLE)?;
        let mut found = vec![];
        for (reader, ticket) in waiting {
            let Some(player) = self
                .auth
                .player_identity(self.network, reader)
                .map_err(status)?
            else {
                continue;
            };
            let epoch = {
                let sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
                match sessions.get(&player).map(|session| session.session()) {
                    Some(session) if session.destination.proxy == proxy => session.epoch,
                    // Offline, or another proxy will ask for these.
                    _ => continue,
                }
            };
            let messages = self
                .store
                .read(|tx| Ok(support::queued(tx, self.network, ticket, BATCH)?))
                .map_err(|_| UNAVAILABLE)?;
            if !messages.is_empty() {
                found.push(Queued {
                    player,
                    epoch,
                    reader,
                    ticket,
                    messages,
                });
            }
        }
        Ok(found)
    }

    // The connection may already be gone or have moved on. The line was
    // written all the same, so this does not depend on the live session.
    pub(super) fn support_shown(&self, shown: Shown) -> Result<(), StatusCode> {
        let Shown {
            reader,
            ticket,
            seq,
            read,
        } = shown;
        self.store
            .write(|tx| {
                Ok(support::acknowledge(
                    tx,
                    self.network,
                    reader,
                    ticket,
                    seq,
                    read,
                )?)
            })
            .map_err(|error| status(ApiError::from(error)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_support_command_is_recognized() {
        assert_eq!(parse("say hi"), None);
        assert_eq!(parse("supporter list"), None);
        assert_eq!(parse("/support"), Some(None));
        assert_eq!(parse("support   "), Some(None));
        assert_eq!(
            parse("/SUPPORT I lost my items"),
            Some(Some("I lost my items".into()))
        );
    }
}
