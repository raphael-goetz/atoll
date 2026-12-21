//! Planned evacuation of draining replicas through the normal switch path.
//!
//! A rollout drains a replaced replica in the directory. Each confirmed
//! session on a draining lobby, or on a game server still waiting for its
//! match, gets one directed move to another ready replica of the same group.
//! The move reserves a seat at the destination like any other switch and
//! releases the old seat only after the destination confirms the player.
//! Players in an active match stay until the match ends.

use std::collections::HashMap;

use atoll_routing::seats::RequestId;
use atoll_types::moderation::Check;
use tokio::sync::oneshot;

use super::{Request, SwitchHandle};
use crate::{Backend, Snapshot};

/// Sessions on this replica may switch servers mid-session.
fn movable(backend: &Backend) -> bool {
    backend.lobby || backend.phase.as_deref() == Some("waiting")
}

impl SwitchHandle {
    /// Request up to 32 moves per pass for confirmed sessions on a draining
    /// replica. Sessions already moving or with a queued request are
    /// skipped and retried on a later pass. Returns the number of submitted
    /// moves. Never blocks on the sessions themselves.
    pub fn evacuate(&self, snapshot: &Snapshot) -> usize {
        let draining: HashMap<(&str, u64), String> = snapshot
            .backends()
            .iter()
            .filter(|b| b.draining && movable(b))
            .map(|b| ((b.replica.as_str(), b.generation), b.effective_group()))
            .collect();
        if draining.is_empty() {
            return 0;
        }
        let mut submitted = 0;
        let sessions = self.sessions();
        for entry in sessions.active.values().filter(|e| e.confirmed) {
            let Some(source) = entry.destination.as_ref().filter(|c| c.placement.is_none()) else {
                continue;
            };
            let target = &source.target;
            let Some(group) = draining
                .get(&(target.replica.as_str(), target.generation))
                .filter(|group| !group.is_empty())
            else {
                continue;
            };
            // Bind the move to this exact socket and claim. A competing
            // transfer can complete while the request waits in the inbox.
            if entry
                .send
                .try_send(Request {
                    drain_source: Some(source.clone()),
                    migration: None,
                    follow: None,
                    id: RequestId::generate(),
                    action: Check::Transfer,
                    instance: None,
                    group: Some(group.clone()),
                    guard: None,
                    reply: oneshot::channel().0,
                })
                .is_ok()
            {
                submitted += 1;
                if submitted == 32 {
                    break;
                }
            }
        }
        drop(sessions);
        if submitted > 0 {
            tracing::debug!(moves = submitted, "Moving players off draining replicas");
        }
        submitted
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use atoll_routing::{
        RouteRequest,
        seats::{Claim, ReservationId, Role},
    };

    use super::*;
    use crate::Profile;

    fn backend(name: &str, draining: bool, lobby: bool) -> Backend {
        Backend {
            routing_group: "hub".into(),
            draining,
            lobby,
            ..Backend::ready(name, 1, (Ipv4Addr::LOCALHOST, 25566).into(), 10)
        }
    }

    #[tokio::test]
    async fn only_confirmed_lobby_sessions_on_draining_replicas_move_within_their_group()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let old = backend("old", true, true);
        let arena = Backend {
            phase: Some("running".into()),
            ..backend("arena", true, false)
        };
        let snapshot = Snapshot::new(
            1,
            vec![old.clone(), arena.clone(), backend("new", false, true)],
        )?;
        let mut sessions = Vec::new();
        for (name, destination) in [("Lobby", &old), ("Match", &arena), ("Moving", &old)] {
            let mut session = handle.register(&Profile::offline(name))?;
            let claim = Claim {
                placement: None,
                reservation: ReservationId::generate(),
                target: destination.candidate().target(),
                member: session.member()?,
                role: Role::Participant,
                expires_at: atoll_types::Timestamp::now(),
            };
            session.confirm(Some(&claim));
            sessions.push(session);
        }
        sessions[2].moving();
        assert_eq!(handle.evacuate(&snapshot), 1);
        // A queued move is not submitted twice.
        assert_eq!(handle.evacuate(&snapshot), 0);
        let request = sessions[0].requests.try_recv()?;
        let mut route = RouteRequest::default();
        assert_eq!(request.apply(&mut route), Check::Transfer);
        assert_eq!(route.group.as_deref(), Some("hub"));
        assert!(route.instance.is_none());
        assert!(sessions[1].requests.try_recv().is_err());
        assert!(sessions[2].requests.try_recv().is_err());
        request.check(&handle, None)?;
        sessions[0].moving();
        assert_eq!(request.check(&handle, None), Err(crate::SwitchError::Stale));
        let waiting = Snapshot::new(
            2,
            vec![Backend {
                phase: Some("waiting".into()),
                ..arena
            }],
        )?;
        assert_eq!(handle.evacuate(&waiting), 1);
        assert_eq!(handle.evacuate(&Snapshot::new(3, vec![])?), 0);
        Ok(())
    }
}
