//! Planned evacuation of draining replicas through the normal switch path.
//!
//! A rollout drains a replaced replica in the directory. Each confirmed
//! session on a draining lobby, or on a game server still waiting for its
//! match, gets one directed move to another ready replica of the same group.
//! The move reserves a seat at the destination like any other switch and
//! releases the old seat only after the destination confirms the player.
//! While replicas on another content release have room, the move goes to one of
//! them: a replica still on the old release is replaced next, which would move
//! the player a second time.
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

fn open(backend: &Backend) -> bool {
    backend.ready && backend.online && !backend.draining && !backend.blocked && !backend.failed
}

/// Free places by the last report. Only a hint: the seat authority decides.
fn room(backend: &Backend) -> u32 {
    let used = backend.connections.unwrap_or(backend.capacity);
    let free = backend
        .capacity
        .saturating_sub(used.saturating_add(backend.pending));
    match (backend.participant_limit, backend.participants) {
        (Some(limit), Some(players)) => free.min(limit.saturating_sub(players)),
        _ => free,
    }
}

/// Where players of one release leave to.
struct Exit {
    group: String,
    /// Places on replicas that run another release.
    room: u32,
    /// Open replicas that still run the release being replaced.
    old: Vec<String>,
}

impl Exit {
    fn new(source: &Backend, snapshot: &Snapshot) -> Self {
        let group = source.effective_group();
        let (mut room_left, mut old) = (0_u32, Vec::new());
        for backend in snapshot.backends() {
            if !open(backend) || backend.effective_group() != group {
                continue;
            }
            if backend.release == source.release {
                old.push(backend.replica.clone());
            } else {
                room_left = room_left.saturating_add(room(backend));
            }
        }
        Self {
            group,
            room: room_left,
            old,
        }
    }

    /// Replicas to avoid for one more player.
    fn avoid(&mut self) -> Vec<String> {
        if self.room == 0 {
            return Vec::new();
        }
        self.room -= 1;
        self.old.clone()
    }
}

impl SwitchHandle {
    /// Request up to 32 moves per pass for confirmed sessions on a draining
    /// replica. Sessions already moving or with a queued request are
    /// skipped and retried on a later pass. Returns the number of submitted
    /// moves. Never blocks on the sessions themselves.
    pub fn evacuate(&self, snapshot: &Snapshot) -> usize {
        let mut exits: HashMap<(String, Option<&str>), Exit> = HashMap::new();
        let draining: HashMap<(&str, u64), (String, Option<&str>)> = snapshot
            .backends()
            .iter()
            .filter(|b| b.draining && movable(b))
            .map(|b| {
                let key = (b.effective_group(), b.release.as_deref());
                exits
                    .entry(key.clone())
                    .or_insert_with(|| Exit::new(b, snapshot));
                ((b.replica.as_str(), b.generation), key)
            })
            .collect();
        if draining.is_empty() {
            return 0;
        }
        let mut submitted = 0;
        let mut sessions = self.sessions();
        let size = sessions.active.len();
        // A quick refusal can empty an inbox before the next pass. Resume
        // after the last submission so later sessions get a turn too.
        let start = sessions.drain_start.min(size);
        let mut next = 0;
        let entries = sessions.active.values().enumerate();
        for (index, entry) in entries
            .cycle()
            .skip(start)
            .take(size)
            .filter(|(_, e)| e.confirmed)
        {
            let Some(source) = entry.destination.as_ref().filter(|c| c.placement.is_none()) else {
                continue;
            };
            let target = &source.target;
            let Some(exit) = draining
                .get(&(target.replica.as_str(), target.generation))
                .filter(|(group, _)| !group.is_empty())
                .and_then(|key| exits.get_mut(key))
            else {
                continue;
            };
            let Ok(place) = entry.send.try_reserve() else {
                continue;
            };
            // Bind the move to this exact socket and claim. A competing
            // transfer can complete while the request waits in the inbox.
            place.send(Request {
                drain_source: Some(source.clone()),
                migration: None,
                follow: None,
                id: RequestId::generate(),
                action: Check::Transfer,
                instance: None,
                group: Some(exit.group.clone()),
                avoid: exit.avoid(),
                guard: None,
                reply: oneshot::channel().0,
            });
            submitted += 1;
            if submitted == 32 {
                next = (index + 1) % size;
                break;
            }
        }
        sessions.drain_start = next;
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

    #[test]
    fn players_leave_for_the_new_release_while_it_has_room() -> Result<(), crate::ProxyError> {
        let on = |name: &str, release: Option<&str>, connections| Backend {
            release: release.map(str::to_owned),
            connections: Some(connections),
            ..backend(name, false, true)
        };
        let source = Backend {
            draining: true,
            ..on("a", None, 3)
        };
        let next = on("next", Some("new"), 9);
        let elsewhere = Backend {
            routing_group: "arena".into(),
            ..on("elsewhere", None, 0)
        };
        let all = vec![source.clone(), on("b", None, 0), next.clone(), elsewhere];
        let mut exit = Exit::new(&source, &Snapshot::new(1, all.clone())?);
        assert_eq!(exit.avoid(), ["b"]);
        // The new lobby is full. A second move later beats no move now.
        assert!(exit.avoid().is_empty());
        // Without a changed release, or before its lobby is ready, any will do.
        for replacement in [
            on("next", None, 0),
            Backend {
                ready: false,
                ..next
            },
        ] {
            let mut all = all.clone();
            all[2] = replacement;
            let mut exit = Exit::new(&source, &Snapshot::new(1, all)?);
            assert!(exit.avoid().is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn refused_moves_do_not_starve_the_next_batch() -> anyhow::Result<()> {
        let handle = SwitchHandle::default();
        let old = backend("old", true, true);
        let view = Snapshot::new(1, vec![old.clone()])?;
        let mut sessions = Vec::new();
        for i in 0..33 {
            let mut session = handle.register(&Profile::offline(&format!("P{i}")))?;
            let claim = Claim {
                placement: None,
                reservation: ReservationId::generate(),
                target: old.candidate().target(),
                member: session.member()?,
                role: Role::Participant,
                expires_at: atoll_types::Timestamp::now(),
            };
            session.confirm(Some(&claim));
            sessions.push(session);
        }
        let mut seen = [false; 33];
        for _ in 0..2 {
            assert_eq!(handle.evacuate(&view), 32);
            for (hit, session) in seen.iter_mut().zip(&mut sessions) {
                *hit |= session.requests.try_recv().is_ok();
            }
        }
        assert!(seen.into_iter().all(|hit| hit));
        Ok(())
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
        assert!(route.excluded.is_empty());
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

    #[tokio::test]
    async fn a_refused_player_may_go_to_an_old_lobby_but_waits_for_an_unavailable_one()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::ProxyError::{Backend as Unavailable, Denied, Full, Restricted};

        let source = backend("a", true, true);
        let snapshot = Snapshot::new(
            1,
            vec![
                source.clone(),
                backend("b", false, true),
                Backend {
                    release: Some("new".into()),
                    connections: Some(0),
                    ..backend("next", false, true)
                },
            ],
        )?;
        for refusal in [Full, Denied, Restricted("No hub for you".into())] {
            let handle = SwitchHandle::default();
            let mut session = handle.register(&Profile::offline("Lobby"))?;
            let claim = Claim {
                placement: None,
                reservation: ReservationId::generate(),
                target: source.candidate().target(),
                member: session.member()?,
                role: Role::Participant,
                expires_at: atoll_types::Timestamp::now(),
            };
            session.confirm(Some(&claim));
            assert_eq!(handle.evacuate(&snapshot), 1);
            let mut request = session.requests.try_recv()?;
            assert!(request.evacuates());
            let excluded = |request: &Request| {
                let mut route = RouteRequest::default();
                request.apply(&mut route);
                route.excluded
            };
            assert_eq!(excluded(&request), ["b"]);
            let id = request.id;
            assert!(!request.widen(&Unavailable));
            assert_eq!(request.id, id);
            assert!(request.widen(&refusal));
            // The authority binds an ID to its first attempt.
            assert_ne!(request.id, id);
            assert!(excluded(&request).is_empty());
            // One more attempt, not an endless series.
            assert!(!request.widen(&refusal));
        }
        Ok(())
    }
}
