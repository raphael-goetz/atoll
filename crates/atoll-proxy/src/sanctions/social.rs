//! One listener worker reconciles bounded batches of current, confirmed
//! sessions. The authority owns all relationships and never sends raw events.

use super::Request;
use crate::{Backend, Proxy, Snapshot};
use atoll_auth::players::game::{Follow, Inbox};
use atoll_routing::seats::{Claim, Role};
use atoll_types::{GroupId, PlayerId, players::SessionEpoch, social::Activity};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{self, MissedTickBehavior},
};

pub(super) const BATCH: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    pub player: PlayerId,
    pub epoch: SessionEpoch,
    pub activity: Option<(u64, Activity, Option<GroupId>)>,
    pub after: Option<u64>,
}

pub(crate) struct Recipient {
    pub confirmed: bool,
    pub player: PlayerId,
    pub epoch: SessionEpoch,
    pub claim: Option<Arc<Claim>>,
    pub inbox: mpsc::Sender<Notification>,
}

pub(crate) struct Notification {
    pub epoch: SessionEpoch,
    pub inbox: Inbox,
}

#[derive(Default)]
struct Progress {
    sequence: u64,
    activity: Option<(Activity, Option<GroupId>)>,
    after: Option<u64>,
}

pub(super) type Reports = Vec<(PlayerId, SessionEpoch, u64, Option<Inbox>)>;

fn phase(backend: &Backend) -> Activity {
    match backend.phase.as_deref() {
        Some("waiting") => Activity::WaitingGame,
        None | Some("lobby") if backend.lobby => Activity::Lobby,
        _ => Activity::ActiveGame,
    }
}

fn classify(claim: Option<&Claim>, backend: Option<&Backend>) -> Activity {
    let Some(claim) = claim else {
        return Activity::Queue;
    };
    if claim.role == Role::Spectator {
        return Activity::Spectating;
    }
    if claim.placement.is_some() {
        return Activity::ActiveGame;
    }
    backend.map(phase).unwrap_or(Activity::ActiveGame)
}

fn eligible(activity: Activity) -> bool {
    matches!(activity, Activity::Lobby | Activity::WaitingGame)
}

/// A fresh source and destination phase check supplements the registry's
/// last observations. Unclassified phases and unassigned seats fail closed.
pub(crate) fn destination(snapshot: &Snapshot, claim: &Claim, follow: Follow) -> Option<String> {
    let source = snapshot
        .backends()
        .iter()
        .find(|b| b.replica == claim.target.replica && b.generation == claim.target.generation)?;
    if source.instance == Some(follow.server) || !eligible(classify(Some(claim), Some(source))) {
        return None;
    }
    let mut candidates = snapshot
        .backends()
        .iter()
        .filter(|b| b.instance == Some(follow.server));
    let target = candidates.next()?;
    (candidates.next().is_none() && eligible(phase(target))).then(|| target.replica.clone())
}

pub(crate) async fn serve(proxy: &Proxy) {
    let Some(edge) = &proxy.sanctions else {
        return std::future::pending().await;
    };
    let mut tick = time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut progress: BTreeMap<SessionEpoch, Progress> = BTreeMap::new();
    let mut sequence = 0_u64;
    loop {
        tick.tick().await;
        sequence = sequence.saturating_add(1);
        let recipients = proxy.switches.social_sessions();
        let snapshot = proxy.directory.snapshot();
        let backends: HashMap<_, _> = snapshot
            .backends()
            .iter()
            .map(|b| ((b.replica.as_str(), b.generation), b))
            .collect();
        let mut next = BTreeMap::new();
        for batch in recipients.chunks(BATCH) {
            let mut queries = Vec::with_capacity(batch.len());
            let mut sent = BTreeMap::new();
            for recipient in batch {
                let Recipient {
                    confirmed,
                    player,
                    epoch,
                    claim,
                    inbox,
                } = recipient;
                let mut state = progress.remove(epoch).unwrap_or_default();
                if !confirmed {
                    // Keep the source sequence during speculative moves. The
                    // same epoch resumes if the destination refuses admission.
                    next.insert(*epoch, state);
                    continue;
                }
                let backend = claim.as_ref().and_then(|c| {
                    backends
                        .get(&(c.target.replica.as_str(), c.target.generation))
                        .copied()
                });
                let activity = classify(claim.as_deref(), backend);
                let group = backend.and_then(|b| b.group);
                let report = (state.activity != Some((activity, group))).then(|| {
                    // Never reuse a sequence after an uncertain HTTP response.
                    state.sequence = state.sequence.saturating_add(1);
                    (state.sequence, activity, group)
                });
                queries.push(Query {
                    player: *player,
                    epoch: *epoch,
                    activity: report,
                    // Reconcile deadlines and time-based policy changes even on a silent network.
                    after: state.after.filter(|_| !sequence.is_multiple_of(30)),
                });
                next.insert(*epoch, state);
                sent.insert((*player, *epoch), (inbox, activity, group));
            }
            if queries.is_empty() {
                continue;
            }
            let Ok(results) = edge
                .shared
                .remote
                .request::<Reports>(Request::Inbox { queries })
                .await
            else {
                continue;
            };
            for (player, epoch, revision, inbox) in results {
                let Some((sender, activity, group)) = sent.remove(&(player, epoch)) else {
                    continue;
                };
                let Some(state) = next.get_mut(&epoch) else {
                    continue;
                };
                state.activity = Some((activity, group));
                if let Some(inbox) = inbox
                    && sender.try_send(Notification { epoch, inbox }).is_err()
                {
                    state.after = None;
                    continue;
                }
                state.after = Some(revision);
            }
        }
        progress = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_routing::seats::{Member, ReservationId};
    use atoll_types::{
        InstanceId, Timestamp,
        players::PlayerRef,
        social::{FollowRequest, PartyId},
    };

    #[test]
    fn only_a_current_lobby_or_waiting_participant_can_follow() {
        let route = |name: &str, port| Backend {
            group: Some(GroupId::generate()),
            instance: Some(InstanceId::generate()),
            ..Backend::ready(name, 1, (std::net::Ipv4Addr::LOCALHOST, port).into(), 8)
        };
        let mut source = route("source", 25565);
        let mut target = route("target", 25566);
        let epoch = SessionEpoch::generate();
        let follow = Follow {
            request: FollowRequest {
                follower_epoch: epoch,
                leader: PlayerRef::generate(),
                party: PartyId::generate(),
                membership_revision: 1,
                leader_epoch: SessionEpoch::generate(),
            },
            server: target.instance.unwrap(),
        };
        let mut claim = Claim {
            member: Member {
                player: PlayerId(uuid::Uuid::from_u128(42)),
                epoch,
                reference: Some(PlayerRef::generate()),
            },
            role: Role::Participant,
            reservation: ReservationId::generate(),
            placement: None,
            expires_at: Timestamp::now(),
            target: source.candidate().target(),
        };
        let can_follow = |a: &Backend, b: &Backend, c: &Claim| {
            destination(
                &Snapshot::new(1, vec![a.clone(), b.clone()]).unwrap(),
                c,
                follow,
            )
            .is_some()
        };
        assert_eq!(classify(None, None), Activity::Queue);
        assert!(can_follow(&source, &target, &claim));
        source.phase = Some("active".into());
        assert!(!can_follow(&source, &target, &claim));
        source.lobby = false;
        source.phase = Some("waiting".into());
        assert!(can_follow(&source, &target, &claim));
        target.phase = Some("active".into());
        assert!(!can_follow(&source, &target, &claim));
        target.phase = None;
        claim.role = Role::Spectator;
        assert!(!can_follow(&source, &target, &claim));
        claim.role = Role::Participant;
        source.generation += 1;
        assert!(!can_follow(&source, &target, &claim));
    }
}
