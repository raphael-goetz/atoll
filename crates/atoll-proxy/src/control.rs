//! Listener-local control for trusted embedders. A request is tied to the
//! socket that owned the UUID when it was submitted, even across reconnects.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{Profile, ProxyError};

/// Outcome of an attempt to move an authenticated session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SwitchError {
    /// The player is offline or the owning connection closed during the move.
    #[error("session closed")]
    Offline,
    /// Another move is already queued.
    #[error("switch queue full")]
    Busy,
    /// This replica is unavailable, already current or failed to admit the player.
    #[error("destination unavailable")]
    Unavailable,
    /// The destination policy declined access.
    #[error("access denied")]
    Denied,
}

pub(crate) struct Request {
    pub(crate) replica: String,
    pub(crate) reply: oneshot::Sender<Result<(), SwitchError>>,
}

struct Entry {
    name: String,
    send: mpsc::Sender<Request>,
}

/// Trusted runtime hook for moves to a named replica on this listener.
/// Callers authorize the requester. The proxy checks the player's admission
/// policy and destination readiness again for every move.
#[derive(Clone, Default)]
pub struct SwitchHandle(Arc<Mutex<HashMap<Uuid, Entry>>>);

impl SwitchHandle {
    fn sessions(&self) -> MutexGuard<'_, HashMap<Uuid, Entry>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wait until the target sends its play login, or until the move fails.
    /// Dropping the caller does not cancel an already submitted move.
    pub async fn switch(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        self.submit(player, replica)?
            .await
            .map_err(|_| SwitchError::Offline)?
    }

    fn submit(
        &self,
        player: Uuid,
        replica: &str,
    ) -> Result<oneshot::Receiver<Result<(), SwitchError>>, SwitchError> {
        if replica.is_empty() || replica.len() > 128 {
            return Err(SwitchError::Unavailable);
        }
        let (reply, result) = oneshot::channel();
        let sessions = self.sessions();
        let entry = sessions.get(&player).ok_or(SwitchError::Offline)?;
        entry
            .send
            .try_send(Request {
                replica: replica.into(),
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => SwitchError::Busy,
                mpsc::error::TrySendError::Closed(_) => SwitchError::Offline,
            })?;
        Ok(result)
    }

    /// Consume only the proxy's own unsigned commands. Never block the
    /// caller's relay waiting for a request addressed to that same relay.
    pub(crate) fn command(&self, player: Uuid, staff: bool, command: &str) -> Option<&'static str> {
        let mut words = command.split_ascii_whitespace();
        let verb = words.next()?;
        if !matches!(verb, "server" | "send") {
            return None;
        }
        if !staff {
            return Some("Access denied");
        }
        let target = if verb == "send" {
            let Some(name) = words.next() else {
                return Some("Use /send <player> <replica>");
            };
            let target = self
                .sessions()
                .iter()
                .find_map(|(&id, entry)| entry.name.eq_ignore_ascii_case(name).then_some(id));
            let Some(id) = target else {
                return Some("Player unavailable");
            };
            id
        } else {
            player
        };
        let (Some(replica), None) = (words.next(), words.next()) else {
            return Some("Use /server <replica> or /send <player> <replica>");
        };
        Some(if self.submit(target, replica).is_ok() {
            "Switch requested"
        } else {
            "Switch unavailable"
        })
    }

    pub(crate) fn register(&self, profile: &Profile) -> Result<Registration, ProxyError> {
        let (send, requests) = mpsc::channel(1);
        let mut sessions = self.sessions();
        if sessions.contains_key(&profile.id) {
            return Err(ProxyError::Denied);
        }
        sessions.insert(
            profile.id,
            Entry {
                name: profile.name.clone(),
                send,
            },
        );
        Ok(Registration {
            owner: self.clone(),
            id: profile.id,
            requests,
        })
    }
}

pub(crate) struct Registration {
    owner: SwitchHandle,
    id: Uuid,
    pub(crate) requests: mpsc::Receiver<Request>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.owner.sessions().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn staff_commands_are_scoped_bounded_and_fenced_by_registration()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let profile = Profile::offline("Visitor");
        let mut session = handle.register(&profile)?;
        let staff = Profile::offline("Staff");
        assert!(handle.register(&profile).is_err());
        assert_eq!(
            handle.command(staff.id, false, "send Visitor game"),
            Some("Access denied")
        );
        assert!(session.requests.try_recv().is_err());
        assert_eq!(
            handle.command(staff.id, true, "send visitor game"),
            Some("Switch requested")
        );
        assert!(matches!(
            handle.submit(profile.id, "other"),
            Err(SwitchError::Busy)
        ));
        assert_eq!(
            session.requests.recv().await.ok_or("no move")?.replica,
            "game"
        );
        let reply = handle.submit(profile.id, "lobby")?;
        drop(session);
        let mut newer = handle.register(&profile)?;
        assert!(reply.await.is_err());
        assert!(newer.requests.try_recv().is_err());
        assert!(handle.command(profile.id, false, "list").is_none());
        Ok(())
    }
}
