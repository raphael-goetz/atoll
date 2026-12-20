//! Listener-local control for trusted embedders. A request is tied to the
//! socket that owned the UUID when it was submitted, even across reconnects.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use atoll_routing::{Purpose, RouteRequest, Target};
use atoll_types::social::{MoveOutcome, MoveRequest, MoveTarget};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{Backend, Profile, ProxyError};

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
    /// Otherwise eligible destinations cannot fit this request.
    #[error("destination full")]
    Full,
    /// The visible destination or verified session changed during the request.
    #[error("destination changed")]
    Stale,
    /// The destination policy declined access.
    #[error("access denied")]
    Denied,
}

/// Network identities verified by a trusted runtime for this move only.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ResolvedPlayers {
    /// The authenticated player whose session and epoch were verified.
    pub player: Uuid,
    /// A visible, eligible party leader for follow requests only.
    pub leader: Option<Uuid>,
}

/// Non-blocking, trusted session and social-policy lookup. Revalidate
/// authorization, both epochs, party revision and visibility on each call.
/// Return `None` if any fact is missing, denied or stale.
pub type MoveResolver = dyn Fn(MoveRequest) -> Option<ResolvedPlayers> + Send + Sync;

struct Guard {
    request: MoveRequest,
    players: ResolvedPlayers,
    resolve: Arc<MoveResolver>,
    destination: Option<Arc<Target>>,
}

pub(crate) struct Request {
    instance: Option<String>,
    group: Option<String>,
    guard: Option<Guard>,
    pub(crate) reply: oneshot::Sender<Result<(), SwitchError>>,
}

impl Request {
    pub(crate) fn apply(&self, route: &mut RouteRequest) {
        route.instance.clone_from(&self.instance);
        route.group.clone_from(&self.group);
        route.purpose = match &self.guard {
            None => Purpose::StaffMove,
            Some(guard) if guard.destination.is_some() => Purpose::Follow,
            Some(_) if route.party_size > 1 => Purpose::PartyMove,
            Some(_) => Purpose::QuickJoin,
        };
    }

    pub(crate) fn check(
        &self,
        handle: &SwitchHandle,
        backend: Option<&Backend>,
    ) -> Result<(), SwitchError> {
        let Some(guard) = &self.guard else {
            return Ok(());
        };
        let players = (guard.resolve)(guard.request).ok_or(SwitchError::Unavailable)?;
        if players != guard.players {
            return Err(SwitchError::Stale);
        }
        if let (Some(leader), Some(expected)) = (players.leader, &guard.destination) {
            let current = handle.destination(leader).ok_or(SwitchError::Unavailable)?;
            if !Arc::ptr_eq(&current, expected)
                || backend.is_some_and(|b| {
                    b.replica != expected.replica || b.generation != expected.generation
                })
            {
                return Err(SwitchError::Stale);
            }
        }
        Ok(())
    }
}

struct Entry {
    name: String,
    send: mpsc::Sender<Request>,
    destination: Option<Arc<Target>>,
}

#[derive(Default)]
struct Sessions {
    active: HashMap<Uuid, Entry>,
    // Classification only. A recent disconnect never grants a seat or access.
    disconnected: VecDeque<(Uuid, Instant)>,
}

/// Trusted runtime hook for moves to a named replica on this listener.
/// Callers authorize the requester. The proxy checks the player's admission
/// policy and destination readiness again for every move.
#[derive(Clone, Default)]
pub struct SwitchHandle(Arc<Mutex<Sessions>>);

impl SwitchHandle {
    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn destination(&self, player: Uuid) -> Option<Arc<Target>> {
        self.sessions().active.get(&player)?.destination.clone()
    }

    /// Request a directed runtime move after authorization. Hidden and absent
    /// leaders are indistinguishable. A leader in transit has no confirmed
    /// destination. The same guard runs again before dialing and cutover.
    pub async fn request_move(
        &self,
        request: MoveRequest,
        resolve: Arc<MoveResolver>,
    ) -> MoveOutcome {
        let Some(players) = resolve(request) else {
            return MoveOutcome::Unavailable;
        };
        let (instance, group, destination) = match (request.target, players.leader) {
            (MoveTarget::Instance(id), None) => (Some(id.to_string()), None, None),
            (MoveTarget::Group(id), None) => (None, Some(id.to_string()), None),
            (MoveTarget::PartyLeader(follow), Some(leader))
                if follow.follower_epoch == request.epoch && leader != players.player =>
            {
                let Some(destination) = self.destination(leader) else {
                    return MoveOutcome::Unavailable;
                };
                (Some(destination.replica.clone()), None, Some(destination))
            }
            _ => return MoveOutcome::Unavailable,
        };
        let guard = Guard {
            request,
            players,
            resolve,
            destination,
        };
        let Ok(result) = self.enqueue(players.player, instance, group, Some(guard)) else {
            return MoveOutcome::Unavailable;
        };
        match result.await {
            Ok(Ok(())) => MoveOutcome::Arrived,
            Ok(Err(SwitchError::Full)) => MoveOutcome::Full,
            Ok(Err(SwitchError::Stale)) | Err(_) => MoveOutcome::Stale,
            Ok(Err(_)) => MoveOutcome::Unavailable,
        }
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
        self.enqueue(player, Some(replica.into()), None, None)
    }

    fn enqueue(
        &self,
        player: Uuid,
        instance: Option<String>,
        group: Option<String>,
        guard: Option<Guard>,
    ) -> Result<oneshot::Receiver<Result<(), SwitchError>>, SwitchError> {
        let (reply, result) = oneshot::channel();
        let sessions = self.sessions();
        let entry = sessions.active.get(&player).ok_or(SwitchError::Offline)?;
        entry
            .send
            .try_send(Request {
                instance,
                group,
                guard,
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
                .active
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
        if sessions.active.contains_key(&profile.id) {
            return Err(ProxyError::Denied);
        }
        let mut reconnect = false;
        sessions.disconnected.retain(|(id, at)| {
            if at.elapsed() >= Duration::from_secs(30) {
                return false;
            }
            if *id == profile.id {
                reconnect = true;
                return false;
            }
            true
        });
        sessions.active.insert(
            profile.id,
            Entry {
                name: profile.name.clone(),
                send,
                destination: None,
            },
        );
        Ok(Registration {
            owner: self.clone(),
            id: profile.id,
            requests,
            reconnect,
            confirmed: false,
        })
    }
}

pub(crate) struct Registration {
    owner: SwitchHandle,
    id: Uuid,
    pub(crate) requests: mpsc::Receiver<Request>,
    pub(crate) reconnect: bool,
    confirmed: bool,
}

impl Registration {
    pub(crate) fn moving(&self) {
        if let Some(entry) = self.owner.sessions().active.get_mut(&self.id) {
            entry.destination = None;
        }
    }

    pub(crate) fn confirm(&mut self, backend: Option<&Backend>) {
        self.confirmed = true;
        if let Some(entry) = self.owner.sessions().active.get_mut(&self.id) {
            entry.destination = backend.map(|b| {
                Arc::new(Target {
                    replica: b.replica.clone(),
                    generation: b.generation,
                })
            });
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut sessions = self.owner.sessions();
        sessions.active.remove(&self.id);
        if self.confirmed {
            if sessions.disconnected.len() >= 4096 {
                sessions.disconnected.pop_front();
            }
            sessions.disconnected.push_back((self.id, Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{
        players::{PlayerRef, SessionEpoch},
        social::{FollowRequest, PartyId},
    };

    #[tokio::test]
    async fn hidden_or_moving_leaders_never_expose_a_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let mut follower = handle.register(&Profile::offline("Follower"))?;
        let mut leader = handle.register(&Profile::offline("Leader"))?;
        let players = ResolvedPlayers {
            player: follower.id,
            leader: Some(leader.id),
        };
        let epoch = SessionEpoch::generate();
        let request = MoveRequest {
            player: PlayerRef::generate(),
            epoch,
            target: MoveTarget::PartyLeader(FollowRequest {
                follower_epoch: epoch,
                leader: PlayerRef::generate(),
                party: PartyId::generate(),
                membership_revision: 1,
                leader_epoch: SessionEpoch::generate(),
            }),
        };
        let backend = Backend::ready("lobby", 1, (std::net::Ipv4Addr::LOCALHOST, 25566).into(), 5);
        leader.confirm(Some(&backend));
        assert_eq!(
            handle.request_move(request, Arc::new(|_| None)).await,
            MoveOutcome::Unavailable
        );
        assert!(follower.requests.try_recv().is_err());
        let (outcome, check) = tokio::join!(
            handle.request_move(request, Arc::new(move |_| Some(players))),
            async {
                let directed = follower.requests.recv().await.ok_or("move missing")?;
                let mut route = RouteRequest::default();
                directed.apply(&mut route);
                assert_eq!(route.instance.as_deref(), Some("lobby"));
                assert_eq!(route.purpose, Purpose::Follow);
                directed.check(&handle, Some(&backend))?;
                leader.moving();
                assert_eq!(
                    directed.check(&handle, Some(&backend)),
                    Err(SwitchError::Unavailable)
                );
                // Even a return to the same generation invalidates this lookup.
                leader.confirm(Some(&backend));
                let result = directed.check(&handle, Some(&backend));
                let _ = directed.reply.send(result);
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        );
        check?;
        assert_eq!(outcome, MoveOutcome::Stale);
        Ok(())
    }

    #[test]
    fn reconnect_requires_a_previously_confirmed_session() -> Result<(), ProxyError> {
        let handle = SwitchHandle::default();
        let profile = Profile::offline("Visitor");
        drop(handle.register(&profile)?);
        let mut first = handle.register(&profile)?;
        assert!(!first.reconnect);
        first.confirm(None);
        drop(first);
        assert!(handle.register(&profile)?.reconnect);
        Ok(())
    }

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
            session
                .requests
                .recv()
                .await
                .ok_or("no move")?
                .instance
                .as_deref(),
            Some("game")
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
