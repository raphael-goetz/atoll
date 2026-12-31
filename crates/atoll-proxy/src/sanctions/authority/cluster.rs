//! Single serialized owner and seat writer, shared by independent listeners.
//! Missing heartbeats fence admission. They never prove a socket closed.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use atoll_auth::players::{PlayerSession, recover_edge_sessions};
use atoll_control::{
    admission::{Authority, Candidate},
    queues::{Attachment, Entrance},
};
use atoll_routing::{
    RouteRequest, RuleSet, Target,
    matchmaking::Facts,
    seats::{Claim, Member, RequestId, ReservationId, SeatError, Status},
};
use atoll_store::{ReadTransaction, Storage, Store, parts::SETS};
use atoll_types::{InstanceId, NetworkId, PlayerId, Timestamp, TokenId, players::SessionEpoch};
use axum::{Router, http::StatusCode, response::Response};
use serde::{Deserialize, Serialize};

use super::{Host, UNAVAILABLE, encode, owner};
use crate::{
    Backend, BackendDirectory, ProxyError,
    seats::{End, Retirement},
};

mod handoff;
pub use handoff::Endpoint;
pub(crate) use handoff::Offer;

const LEASE: Duration = Duration::from_secs(12);
// Login can wait for Java configuration, a required pack and the load proof.
const PREPARING: Duration = Duration::from_secs(150);
pub(crate) const BATCH: usize = 64;

/// Aggregate presence contains no player or backend identifiers. Counts include
/// fenced attachments until the authority learns the definitive outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// Authenticated connections preparing a destination.
    pub connecting: u32,
    /// Confirmed limbo connections.
    pub queued: u32,
    /// Confirmed occupants.
    pub playing: u32,
    /// Subset of the above whose expired lease must be reconciled.
    pub fenced: u32,
    /// Subset of the above that staff hid, or that observes a player.
    #[serde(default)]
    pub concealed: u32,
}
impl Counts {
    /// Unique active accounts across all listeners, without concealed people.
    pub fn total(self) -> u32 {
        self.connecting
            .saturating_add(self.queued)
            .saturating_add(self.playing)
            .saturating_sub(self.concealed)
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Directory {
    pub revision: u64,
    pub policy: u64,
    pub rules: RuleSet,
    pub backends: Vec<(Backend, bool)>,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Survey {
    pub counts: Counts,
    pub managed: bool,
    pub directory: Option<Directory>,
    /// The servers answer `/play` and `/lobby` themselves.
    #[serde(default)]
    pub own_commands: bool,
    /// Chat commands of installed parts, without the slash. The servers
    /// answer them. Java clients learn them from there.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub part_commands: BTreeSet<String>,
    /// Ordered holds and acknowledged queue attachments are supported.
    #[serde(default)]
    pub receipts: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    pub player: PlayerId,
    pub epoch: SessionEpoch,
    pub occupied: Option<ReservationId>,
    /// The player is between two worlds, or waits for this authority. The
    /// connection is alive, and the seat and the epoch may just be changing.
    #[serde(default)]
    pub moving: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Operation {
    Survey {
        after: Option<u64>,
    },
    Renew {
        records: Vec<Inventory>,
    },
    Issue {
        member: Member,
        destination: InstanceId,
        host: String,
        waiting: Option<Attachment>,
    },
    Available,
    Grant(Member),
    Pressure(Member),
    Reserve {
        // The listener orders attempts independently of the durable request
        // ID, which can be shared by a party or several routing candidates.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<u64>,
        id: RequestId,
        member: Member,
        route: Box<RouteRequest>,
        target: Target,
        reclaim: bool,
        budget: Duration,
    },
    AbandonHold {
        player: PlayerId,
        epoch: SessionEpoch,
        order: u64,
    },
    Redeem(Claim),
    Confirm {
        claim: Claim,
        epoch: SessionEpoch,
    },
    Retire(Retirement),
    Enqueue {
        member: Member,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        receipt: bool,
        // Address requests keep their original wire representation.
        #[serde(rename = "host")]
        entrance: Entrance,
        permissions: Vec<String>,
        facts: Facts,
    },
    AcceptQueue {
        member: Member,
        key: Attachment,
    },
    Positions(Vec<(Attachment, bool)>),
    Leave {
        key: Attachment,
        retain: bool,
    },
}

struct QueueAttachment {
    epoch: SessionEpoch,
    key: Attachment,
    accepted: bool,
}

struct Lease {
    grant: Option<Box<Claim>>,
    proxy: InstanceId,
    epoch: SessionEpoch,
    // At startup a listener entering limbo may still be waiting for this
    // move's answer. It can prove liveness, never a seat or a new operation.
    recovering_from: Option<SessionEpoch>,
    until: Timestamp,
    occupied: Option<Claim>,
    pending: Option<Claim>,
    pending_order: Option<u64>,
    cancelled_through: u64,
    attachment: Option<QueueAttachment>,
    queued: bool,
}

impl Lease {
    fn new(session: &PlayerSession, until: Timestamp) -> Self {
        Self {
            grant: None,
            proxy: session.session().destination.proxy,
            epoch: session.session().epoch,
            recovering_from: None,
            until,
            occupied: None,
            pending: None,
            pending_order: None,
            cancelled_through: 0,
            attachment: None,
            queued: false,
        }
    }
    fn owns(&self, proxy: InstanceId, epoch: SessionEpoch) -> bool {
        self.proxy == proxy && self.epoch == epoch
    }
}

#[derive(Default)]
struct State {
    handoffs: handoff::Handoffs,
    owners: BTreeMap<PlayerId, Lease>,
    revoked: std::collections::BTreeSet<InstanceId>,
    aside: Aside,
}

/// Facts from the store that a survey passes on.
#[derive(Clone, Default)]
struct Aside {
    concealed: u32,
    own_commands: bool,
    part_commands: BTreeSet<String>,
}

impl Aside {
    fn read(host: &Host) -> Self {
        let concealed = host.auth.concealed_players(host.network);
        let help = host
            .store
            .read(|tx| Ok(atoll_control::lobby_help(tx, host.network)?));
        let installed = host.store.read(|tx| tx.get(SETS, &host.network));
        if concealed.is_err() || help.is_err() || installed.is_err() {
            // A survey must not fail because of them. It keeps admission open.
            tracing::warn!("Concealed players, queue settings or parts could not be read");
        }
        let installed = installed.ok().flatten();
        let names = installed.iter().flat_map(|row| row.value.commands());
        Self {
            concealed: concealed.unwrap_or_default(),
            own_commands: help.is_ok_and(|help| !help.commands),
            part_commands: names.map(|(name, _)| name.to_owned()).collect(),
        }
    }
}

impl State {
    fn counts(&self, now: Timestamp) -> Counts {
        let mut result = Counts {
            concealed: self.aside.concealed,
            ..Counts::default()
        };
        for lease in self.owners.values() {
            if lease.until <= now {
                result.fenced += 1;
            }
            if lease.pending.is_some() {
                result.connecting += 1;
            } else if lease.occupied.is_some() {
                result.playing += 1;
            } else if lease.queued {
                result.queued += 1;
            } else {
                result.connecting += 1;
            }
        }
        result
    }

    fn current(
        &mut self,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
    ) -> Result<&mut Lease, SeatError> {
        self.owners
            .get_mut(&player)
            .filter(|lease| lease.owns(proxy, epoch))
            .ok_or(SeatError::Stale)
    }
}

pub(super) struct Cluster {
    seats: Authority,
    directory: Arc<dyn BackendDirectory>,
    state: Mutex<State>,
}

/// Operator handle retained by the control process. Never give this to a proxy.
#[derive(Clone)]
pub struct ClusterHandle(Arc<Host>);

impl ClusterHandle {
    /// Read network-wide confirmed, queued and preparing counts.
    pub fn counts(&self) -> Result<Counts, SeatError> {
        let cluster = self.0.cluster.as_ref().ok_or(SeatError::Unavailable)?;
        Ok(cluster.lock()?.counts(Timestamp::now()))
    }

    /// After independently confirming the entire listener has terminated,
    /// fence its credential binding and retire its exact remaining claims.
    /// A timeout or failed ping is insufficient evidence of termination.
    pub fn retire_listener(&self, proxy: InstanceId) -> Result<(), SeatError> {
        let host = &self.0;
        let cluster = host.cluster.as_ref().ok_or(SeatError::Unavailable)?;
        let mut sessions = host.sessions.lock().map_err(|_| SeatError::Unavailable)?;
        let mut state = cluster.lock()?;
        state.revoked.insert(proxy);
        state.handoffs.revoke(proxy);
        let players: Vec<_> = state
            .owners
            .iter()
            .filter(|(_, l)| l.proxy == proxy)
            .map(|(&id, _)| id)
            .collect();
        for id in players {
            let session = sessions.get(&id).ok_or(SeatError::Stale)?;
            let lease = state.owners.get(&id).ok_or(SeatError::Stale)?;
            if !lease.owns(proxy, session.session().epoch) {
                return Err(SeatError::Stale);
            }
            cluster.release(lease)?;
            host.auth
                .retire_player_session(session)
                .map_err(|_| SeatError::Unavailable)?;
            host.detach(&mut sessions, id);
            state.owners.remove(&id);
        }
        Ok(())
    }
}

/// Mount one authenticated network authority for independent proxy processes.
/// Pass a clone of the management API's authenticator so that both services
/// share pending menu clicks. Use the same store, seat authority and replica
/// directory. Standalone seats are supported for isolated test deployments.
/// Run construction on a blocking worker, including startup inventory reads.
pub fn cluster_authority(
    auth: atoll_auth::Authenticator,
    store: Store,
    network: NetworkId,
    proxies: BTreeMap<TokenId, InstanceId>,
    seats: Authority,
    directory: Arc<dyn BackendDirectory>,
) -> Result<(Router, ClusterHandle), ProxyError> {
    if !auth.belongs_to(&store) {
        return Err(ProxyError::Config("cluster authenticator store mismatch"));
    }
    if seats.is_managed() && !seats.belongs_to(&store, network) {
        return Err(ProxyError::Config(
            "cluster admission store or network mismatch",
        ));
    }
    let mut host = Host::with_auth(auth, store, network, proxies);
    let mut state = State::default();
    let now = Timestamp::now();
    for session in recover_edge_sessions(&host.store, network).map_err(|_| ProxyError::Cache)? {
        let id = session.subject().player;
        let mut lease = Lease::new(&session, now);
        if session.session().destination.backend == lease.proxy {
            lease.recovering_from = session.transferred_from();
        }
        state.owners.insert(id, lease);
        host.sessions
            .get_mut()
            .map_err(|_| ProxyError::Cache)?
            .insert(id, session);
    }
    for (claim, status) in seats.active_claims().map_err(|_| ProxyError::Cache)? {
        if status == Status::Grant {
            continue;
        }
        if let Some(lease) = state.owners.get_mut(&claim.member.player) {
            match status {
                Status::Occupied => lease.occupied = Some(claim),
                Status::Held | Status::Redeemed | Status::Uncertain => lease.pending = Some(claim),
                _ => {}
            }
        } else if status != Status::Held {
            return Err(ProxyError::Cache);
        }
    }
    host.cluster = Some(Cluster {
        seats,
        directory,
        state: Mutex::new(state),
    });
    let host = Arc::new(host);
    Ok((super::shared_router(host.clone()), ClusterHandle(host)))
}

fn answer<T: Serialize>(result: Result<T, SeatError>) -> Result<Response, StatusCode> {
    encode(result)
}

impl Cluster {
    fn lock(&self) -> Result<MutexGuard<'_, State>, SeatError> {
        self.state.lock().map_err(|_| SeatError::Unavailable)
    }

    fn available(&self, state: &State, proxy: InstanceId) -> Result<(), SeatError> {
        if state.revoked.contains(&proxy) || state.counts(Timestamp::now()).fenced > 0 {
            return Err(SeatError::Unavailable);
        }
        self.seats.available()
    }

    pub(super) fn check(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        epoch: SessionEpoch,
    ) -> Result<(), StatusCode> {
        self.lock()
            .map_err(|_| UNAVAILABLE)?
            .current(proxy, player, epoch)
            .map_err(|_| StatusCode::CONFLICT)
            .and_then(|lease| {
                if lease.until > Timestamp::now() {
                    Ok(())
                } else {
                    Err(UNAVAILABLE)
                }
            })
    }

    pub(super) fn login(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        previous: Option<(SessionEpoch, InstanceId)>,
    ) -> Result<(), StatusCode> {
        let mut state = self.lock().map_err(|_| UNAVAILABLE)?;
        self.available(&state, proxy).map_err(|_| UNAVAILABLE)?;
        if let Some((epoch, server)) = previous {
            let lease = state
                .current(proxy, player, epoch)
                .map_err(|_| StatusCode::CONFLICT)?;
            // Limbo lives on the owning proxy. No destination epoch may be
            // minted from an unverified server name or a superseded claim.
            if server != proxy {
                let claim = lease
                    .pending
                    .as_ref()
                    .filter(|claim| claim.member.epoch == epoch)
                    .ok_or(StatusCode::CONFLICT)?;
                if self.seats.status(claim).map_err(|_| UNAVAILABLE)? != Status::Redeemed
                    || !self.directory.snapshot().backends().iter().any(|backend| {
                        backend.instance == Some(server)
                            && backend.replica == claim.target.replica
                            && backend.generation == claim.target.generation
                            && backend.ready
                            && backend.online
                            && !backend.blocked
                            && !backend.failed
                            && !backend.draining
                    })
                {
                    return Err(StatusCode::CONFLICT);
                }
            }
        } else if state.owners.contains_key(&player) {
            return Err(StatusCode::CONFLICT);
        }
        Ok(())
    }

    pub(super) fn bind(
        &self,
        session: &PlayerSession,
        grant: Option<Box<Claim>>,
    ) -> Result<(), StatusCode> {
        let mut state = self.lock().map_err(|_| UNAVAILABLE)?;
        let until = Timestamp::now().checked_add(PREPARING).ok_or(UNAVAILABLE)?;
        // A replay of the current epoch proves the listener is still there.
        // It must not consume a migration grant or revoke a later handoff.
        if let Some(lease) = state.owners.get_mut(&session.subject().player)
            && lease.owns(session.session().destination.proxy, session.session().epoch)
        {
            lease.recovering_from = None;
            lease.until = until;
            return Ok(());
        }
        state.handoffs.invalidate(session.subject().player);
        let lease = state
            .owners
            .entry(session.subject().player)
            .or_insert_with(|| Lease::new(session, until));
        lease.grant = grant;
        lease.epoch = session.session().epoch;
        lease.recovering_from = None;
        lease.until = until;
        Ok(())
    }

    fn release(&self, lease: &Lease) -> Result<(), SeatError> {
        if let Some(claim) = &lease.pending {
            Retirement {
                claim: claim.clone(),
                end: End::Reconcile,
                at: Timestamp::now(),
            }
            .apply(&self.seats)?;
        }
        if let Some(claim) = &lease.occupied {
            self.seats
                .edge_lost_at(claim, lease.until.min(Timestamp::now()))?;
        }
        // Enqueue and disconnect run under the same owner lock. An enqueue
        // that won the race may never have reached the listener. Only a
        // delivered place earns reconnect grace. Leave can also arrive first.
        if let Some(queue) = &lease.attachment
            && queue.epoch == lease.epoch
            && let Err(error) = self.seats.leave_queue(queue.key, queue.accepted)
        {
            // The seat authority refuses this while it is closed, and an owner
            // kept for it would run out and stop it from ever reopening. The
            // ticket ends with its own lease.
            tracing::warn!(
                ?error,
                "A departed player's queue ticket was left to expire"
            );
        }
        Ok(())
    }

    pub(super) fn disconnect(
        &self,
        player: PlayerId,
        proxy: InstanceId,
        epoch: SessionEpoch,
        close: impl FnOnce() -> Result<(), StatusCode>,
    ) -> Result<(), StatusCode> {
        let mut state = self.lock().map_err(|_| UNAVAILABLE)?;
        let lease = state
            .current(proxy, player, epoch)
            .map_err(|_| StatusCode::CONFLICT)?;
        self.release(lease).map_err(|_| UNAVAILABLE)?;
        // Seat retirement is idempotent. Keep the owner until the live
        // session is durably closed, so a failed write can be retried.
        close()?;
        state.owners.remove(&player);
        Ok(())
    }

    fn renew(
        &self,
        state: &mut State,
        proxy: InstanceId,
        records: Vec<Inventory>,
    ) -> Result<Vec<(PlayerId, SessionEpoch)>, SeatError> {
        if records.len() > BATCH {
            return Err(SeatError::Ineligible);
        }
        let now = Timestamp::now();
        let until = now.checked_add(LEASE).ok_or(SeatError::Unavailable)?;
        let mut stale = Vec::new();
        for record in records {
            let Some(lease) = state.owners.get_mut(&record.player).filter(|lease| {
                lease.owns(proxy, record.epoch)
                    || (record.moving
                        && record.occupied.is_none()
                        && lease.proxy == proxy
                        && lease.recovering_from == Some(record.epoch))
            }) else {
                if !record.moving {
                    stale.push((record.player, record.epoch));
                }
                continue;
            };
            if !record.moving && record.occupied != lease.occupied.as_ref().map(|c| c.reservation) {
                continue;
            }
            if lease.until <= now
                && let Some(claim) = &lease.occupied
                && self.seats.status(claim)? != Status::Occupied
            {
                continue;
            }
            if lease.epoch == record.epoch {
                lease.recovering_from = None;
            }
            if record.moving {
                // The time to prepare a destination is longer than a lease.
                lease.until = lease.until.max(until);
                continue;
            }
            lease.queued = record.occupied.is_none();
            lease.until = until;
        }
        if self.seats.needs_reconciliation() && state.counts(now).fenced == 0 {
            let claims: Vec<_> = state
                .owners
                .values()
                .filter_map(|lease| lease.occupied.clone())
                .collect();
            self.seats.resume_after_failure(&claims)?;
        }
        Ok(stale)
    }

    pub(super) fn dispatch(
        &self,
        host: &Host,
        proxy: InstanceId,
        op: Operation,
    ) -> Result<Response, StatusCode> {
        // Visits every session of the network, so not while others wait.
        let aside = matches!(op, Operation::Survey { .. }).then(|| Aside::read(host));
        // Match attach's lock order. No socket I/O while either lock is held.
        let sessions = host.sessions.lock().map_err(|_| UNAVAILABLE)?;
        let mut state = self.lock().map_err(|_| UNAVAILABLE)?;
        if let Some(aside) = aside {
            state.aside = aside;
        }
        answer(self.execute(host, &sessions, &mut state, proxy, op))
    }

    fn execute(
        &self,
        host: &Host,
        sessions: &BTreeMap<PlayerId, PlayerSession>,
        state: &mut State,
        proxy: InstanceId,
        op: Operation,
    ) -> Result<serde_json::Value, SeatError> {
        fn result(value: impl Serialize) -> Result<serde_json::Value, SeatError> {
            serde_json::to_value(value).map_err(|_| SeatError::Unavailable)
        }
        let member_ok = |member: Member| -> Result<(), SeatError> {
            let handle = owner(sessions.get(&member.player), proxy, member.epoch)
                .map_err(|_| SeatError::Stale)?;
            let ctx = host
                .auth
                .player_context(handle)
                .map_err(|_| SeatError::Stale)?;
            if member.reference.is_none() || ctx.principal.id.parse().ok() != member.reference {
                return Err(SeatError::Stale);
            }
            Ok(())
        };
        let seats = &self.seats;
        if state.revoked.contains(&proxy) {
            return Err(SeatError::Stale);
        }
        if !matches!(
            op,
            Operation::Survey { .. }
                | Operation::Renew { .. }
                | Operation::AbandonHold { .. }
                | Operation::Retire(_)
                | Operation::Leave { .. }
        ) {
            self.available(state, proxy)?;
        }
        match op {
            Operation::Survey { after } => {
                let view = self.directory.snapshot();
                let counts = state.counts(Timestamp::now());
                if counts.fenced == 0 && !seats.needs_reconciliation() {
                    seats.refresh()?;
                }
                result(Survey {
                    counts,
                    receipts: true,
                    managed: seats.is_managed(),
                    own_commands: state.aside.own_commands,
                    part_commands: state.aside.part_commands.clone(),
                    directory: (after != Some(view.revision())).then(|| Directory {
                        revision: view.revision(),
                        policy: view.policy_revision(),
                        rules: view.policy.rules(),
                        backends: view
                            .backends()
                            .iter()
                            .map(|b| (b.clone(), b.includes_local))
                            .collect(),
                    }),
                })
            }
            Operation::Renew { records } => result(self.renew(state, proxy, records)?),
            Operation::Issue {
                member,
                destination,
                host,
                waiting,
            } => {
                member_ok(member)?;
                result(self.issue(state, proxy, member, destination, host, waiting)?)
            }
            Operation::Available => result(()),
            Operation::Grant(member) => {
                member_ok(member)?;
                let lease = state.current(proxy, member.player, member.epoch)?;
                // Keep the original route hint even if grace ran out. A
                // stale reclaim then goes through ordinary lobby fallback.
                result(match &lease.grant {
                    Some(claim) => Some(claim.target.clone()),
                    None => seats.grant(member.player)?,
                })
            }
            Operation::Pressure(member) => {
                member_ok(member)?;
                result(seats.pressure(member.player)?)
            }
            Operation::Reserve {
                order,
                id,
                member,
                route,
                target,
                reclaim,
                budget,
            } => {
                member_ok(member)?;
                let lease = state.current(proxy, member.player, member.epoch)?;
                if order.is_some_and(|n| n <= lease.cancelled_through) {
                    return Err(SeatError::Stale);
                }
                let view = self.directory.snapshot();
                let backend = view
                    .backends()
                    .iter()
                    .find(|b| b.replica == target.replica && b.generation == target.generation)
                    .ok_or(SeatError::Stale)?;
                let claim = seats.reserve_with_grant(
                    id,
                    member,
                    &route,
                    Candidate {
                        replica: &backend.candidate(),
                        includes_local: backend.includes_local,
                        policy: view.policy.clone(),
                        reclaim,
                    },
                    budget,
                    lease.grant.as_deref(),
                )?;
                lease.until = Timestamp::now()
                    .checked_add(PREPARING)
                    .ok_or(SeatError::Unavailable)?;
                lease.pending = Some(claim.clone());
                lease.pending_order = order;
                result(claim)
            }
            Operation::AbandonHold { player, order, .. } => {
                // A timed-out request may still be waiting for this lock.
                // Fence that attempt even if its hold is not visible yet.
                // The player can have a newer epoch by the time of a retry. The
                // order alone names the hold, as a listener never repeats one.
                let Some(lease) = state.owners.get_mut(&player).filter(|l| l.proxy == proxy) else {
                    return result(());
                };
                if order == 0 {
                    return Err(SeatError::Stale);
                }
                lease.cancelled_through = lease.cancelled_through.max(order);
                if lease.pending_order == Some(order)
                    && let Some(claim) = &lease.pending
                {
                    match seats.status(claim)? {
                        Status::Held => seats.release(claim)?,
                        Status::Released => {}
                        // Only the normal retirement path has proof of
                        // departure after a server redeemed this claim.
                        _ => return result(()),
                    }
                    lease.pending = None;
                }
                result(())
            }
            Operation::Redeem(claim) => {
                let lease = state.current(proxy, claim.member.player, claim.member.epoch)?;
                if lease.pending.as_ref() != Some(&claim) {
                    return Err(SeatError::Stale);
                }
                seats.redeem(&claim)?;
                result(())
            }
            Operation::Confirm { claim, epoch } => {
                let lease = state.current(proxy, claim.member.player, epoch)?;
                if lease.pending.as_ref() != Some(&claim) && lease.occupied.as_ref() != Some(&claim)
                {
                    return Err(SeatError::Stale);
                }
                let session = owner(sessions.get(&claim.member.player), proxy, epoch)
                    .map_err(|_| SeatError::Stale)?;
                let view = self.directory.snapshot();
                if !view.backends().iter().any(|b| {
                    b.replica == claim.target.replica
                        && b.generation == claim.target.generation
                        && b.instance == Some(session.session().destination.backend)
                }) {
                    return Err(SeatError::Stale);
                }
                if let Some(old) = lease.occupied.as_ref().filter(|old| **old != claim) {
                    // The client has crossed the cutover barrier. An earlier
                    // asynchronous release may still be in flight.
                    seats.release(old)?;
                }
                seats.confirm(&claim, epoch)?;
                lease.occupied = Some(claim);
                lease.pending = None;
                lease.attachment = None;
                lease.queued = false;
                lease.until = Timestamp::now()
                    .checked_add(LEASE)
                    .ok_or(SeatError::Unavailable)?;
                result(())
            }
            Operation::Retire(retirement) => {
                let claim = &retirement.claim;
                let Some(lease) = state
                    .owners
                    .get_mut(&claim.member.player)
                    .filter(|l| l.proxy == proxy)
                else {
                    return result(());
                };
                if lease.pending.as_ref() == Some(claim) {
                    retirement.apply(seats)?;
                    lease.pending = None;
                } else if lease.occupied.as_ref() == Some(claim) {
                    retirement.apply(seats)?;
                    lease.occupied = None;
                }
                result(())
            }
            Operation::Enqueue {
                member,
                receipt,
                entrance,
                permissions,
                facts,
            } => {
                member_ok(member)?;
                if matches!(entrance, Entrance::Menu { .. })
                    && sessions
                        .get(&member.player)
                        .is_none_or(|session| session.session().destination.backend != proxy)
                {
                    return Err(SeatError::Stale);
                }
                let lease = state.current(proxy, member.player, member.epoch)?;
                let ticket = seats.enqueue_at(member, &entrance, &permissions, facts)?;
                lease.attachment = Some(QueueAttachment {
                    epoch: member.epoch,
                    key: ticket.0,
                    accepted: !receipt || matches!(entrance, Entrance::Resume { .. }),
                });
                lease.queued = true;
                lease.until = Timestamp::now()
                    .checked_add(LEASE)
                    .ok_or(SeatError::Unavailable)?;
                result(ticket)
            }
            Operation::AcceptQueue { member, key } => {
                let lease = state.current(proxy, member.player, member.epoch)?;
                let queue = lease
                    .attachment
                    .as_mut()
                    .filter(|q| q.epoch == member.epoch && q.key == key)
                    .ok_or(SeatError::Stale)?;
                queue.accepted = true;
                result(())
            }
            Operation::Positions(keys) => {
                if keys.len() > BATCH {
                    return Err(SeatError::Stale);
                }
                let owned = |key: &Attachment| {
                    state
                        .owners
                        .get(&key.player())
                        .is_some_and(|l| l.proxy == proxy)
                };
                if keys.iter().all(|(key, _)| owned(key)) {
                    return result(seats.queue_positions(&keys)?);
                }
                // A player can leave after the listener collects its batch.
                // Renew only owned tickets and preserve every reply's position.
                let valid: Vec<_> = keys.iter().filter(|(key, _)| owned(key)).copied().collect();
                if valid.is_empty() {
                    return Err(SeatError::Stale);
                }
                let mut pulse = seats.queue_positions(&valid)?;
                let mut replies = pulse.positions.into_iter();
                pulse.positions = keys
                    .iter()
                    .map(|(key, _)| {
                        if owned(key) {
                            replies.next().unwrap_or(Err(SeatError::Unavailable))
                        } else {
                            Err(SeatError::Stale)
                        }
                    })
                    .collect();
                result(pulse)
            }
            Operation::Leave { key, retain } => {
                if state
                    .owners
                    .get(&key.player())
                    .is_some_and(|l| l.proxy != proxy)
                {
                    return Err(SeatError::Stale);
                }
                seats.leave_queue(key, retain)?;
                if let Some(lease) = state.owners.get_mut(&key.player())
                    && lease.attachment.as_ref().is_some_and(|q| q.key == key)
                {
                    lease.attachment = None;
                }
                result(())
            }
        }
    }
}

#[cfg(test)]
mod tests;
