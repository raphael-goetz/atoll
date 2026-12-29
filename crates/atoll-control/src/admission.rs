//! Single admission writer per network. Managed edges use the control store's
//! transaction boundary, including the live routing revision, session epochs,
//! social roster, limits and request receipt. Call these synchronous methods on
//! a blocking worker. Standalone embeddings may share a cloned authority.

mod directory;
mod losses;
mod queues;
mod receipts;
mod reserve;

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use atoll_routing::{
    CompiledPolicy, Purpose, Replica, Target,
    seats::{
        Claim, Inspection, Ledger, Limits, Member, Pressure, RequestId, SeatError, SeatMetrics,
        Status,
    },
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, InstanceId, NetworkId, PlayerId, Timestamp, moderation::Check, players::SessionEpoch,
    social::PartyId,
};

use crate::limits;
use directory::Cache;
pub(crate) use directory::invalidate;
pub(crate) use losses::disconnects;
pub use reserve::{Candidate, MAX_PACK_BUDGET};

pub(crate) const LEDGER: Table<NetworkId, Ledger> = Table::new("control.seats", 1);
// The bundled edge checkpoints while it has live players. A long outage
// cannot create fresh grace time when the installation finally restarts.
const EDGE_SEEN: Table<NetworkId, Timestamp> = Table::new("control.seat_edge_seen", 1);

pub(crate) fn load(tx: &impl ReadTransaction, network: NetworkId) -> atoll_store::Result<Ledger> {
    Ok(tx
        .get(LEDGER, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

pub(crate) fn inspect(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<Inspection, ApiError> {
    Ok(load(tx, network)?.inspect(now))
}

/// Whether this player has a confirmed seat on this process lifetime. A player
/// on the way there does not have one yet.
pub fn on_instance(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
    (instance, generation): (InstanceId, u64),
    now: Timestamp,
) -> Result<bool, ApiError> {
    seated(
        tx,
        network,
        player,
        (instance, generation),
        now,
        |_, status| status == Status::Occupied,
    )
}

/// Whether this player is on the way to this process lifetime. The player
/// directory lists the destination already before the server confirms them.
pub fn arriving(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
    target: (InstanceId, u64),
    now: Timestamp,
) -> Result<bool, ApiError> {
    seated(
        tx,
        network,
        player,
        target,
        now,
        |claim, status| match status {
            Status::Held | Status::Redeemed => true,
            // Past its deadline this seat can never be confirmed.
            Status::Uncertain => now < claim.expires_at,
            _ => false,
        },
    )
}

fn seated(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
    (instance, generation): (InstanceId, u64),
    now: Timestamp,
    wanted: impl Fn(&Claim, Status) -> bool,
) -> Result<bool, ApiError> {
    let replica = instance.to_string();
    Ok(load(tx, network)?.claims(now).any(|(claim, status)| {
        wanted(claim, status)
            && claim.member.player == player
            && claim.target.generation == generation
            && claim.target.replica == replica
    }))
}

pub(crate) fn pressure(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<Pressure, ApiError> {
    Ok(load(tx, network)?.pressure(&[], now))
}

#[derive(Default)]
struct Local {
    ledger: Ledger,
    inputs: Inputs,
}

#[derive(Default)]
struct Inputs {
    edge_seen: Option<Timestamp>,
    limits: Limits,
    policy: Arc<CompiledPolicy>,
    directory: BTreeMap<String, (Replica, bool)>,
    pinned: bool,
    parties: BTreeMap<PartyId, (u64, Vec<Member>)>,
    receipts: receipts::Receipts,
    queue: crate::queues::Book,
    queue_policy: crate::queues::QueuePolicy,
}

enum Source {
    Managed(Store, NetworkId),
    Standalone(Box<Mutex<Local>>),
}

enum Context<'a> {
    Managed(
        &'a mut WriteTx,
        NetworkId,
        &'a Cache,
        &'a mut Option<queues::Pending>,
    ),
    Standalone(&'a mut Inputs),
}

/// A handle to one authority. Clones share availability and admission state.
/// Reopening a managed handle retains committed request IDs and seat states.
#[derive(Clone)]
pub struct Authority {
    source: Arc<Source>,
    failures: Arc<AtomicU64>,
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    metrics: Option<SeatMetrics>,
    cache: Arc<Cache>,
}

type ResultSeat<T> = Result<T, SeatError>;

impl Authority {
    fn new(source: Source) -> Self {
        Self {
            source: Arc::new(source),
            failures: Arc::default(),
            clock: Arc::new(Timestamp::now),
            metrics: None,
            cache: Arc::default(),
        }
    }

    /// The control installation's durable authority.
    pub fn managed(store: Store, network: NetworkId) -> Self {
        Self::new(Source::Managed(store, network))
    }

    /// In-process installation without a control store.
    pub fn standalone() -> Self {
        Self::local(Limits::default(), Timestamp::now)
    }

    /// Install an in-process policy and an authority clock, including for
    /// deterministic simulations. Only managed networks use registry settings.
    pub fn local(limits: Limits, clock: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        let mut state = Local::default();
        state.inputs.limits = limits;
        let mut authority = Self::new(Source::Standalone(Box::new(Mutex::new(state))));
        authority.clock = Arc::new(clock);
        authority
    }

    /// Whether a managed runtime must present a load proof.
    pub fn is_managed(&self) -> bool {
        matches!(&*self.source, Source::Managed(..))
    }

    /// Verify a trusted coordinator was given the same installation and network.
    pub fn belongs_to(&self, store: &Store, network: NetworkId) -> bool {
        matches!(&*self.source, Source::Managed(db,id) if *id==network && db.data_dir()==store.data_dir())
    }

    /// Emit fixed-cardinality measurements into the host's registry.
    #[must_use]
    pub fn with_metrics(mut self, metrics: SeatMetrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    fn result<T>(&self, result: ResultSeat<T>) -> ResultSeat<T> {
        if let (Err(error), Some(metrics)) = (&result, &self.metrics) {
            metrics.failed(*error);
        }
        result
    }

    fn unavailable(&self, _: atoll_store::Error) -> SeatError {
        // A lost commit reply may have reached disk. Successful connectivity
        // alone cannot establish whether the actor still owns the claim.
        self.failures.fetch_add(1, Ordering::AcqRel);
        if let Some(metrics) = &self.metrics {
            metrics.failed(SeatError::Unavailable);
        }
        SeatError::Unavailable
    }

    fn read<T>(&self, action: impl FnOnce(&Ledger, Timestamp) -> ResultSeat<T>) -> ResultSeat<T> {
        let run = |ledger: &Ledger| {
            let now = (self.clock)();
            if let Some(metrics) = &self.metrics {
                metrics.refresh(ledger, now);
            }
            action(ledger, now)
        };
        let outcome = match &*self.source {
            Source::Standalone(state) => {
                let state = state.lock().map_err(|_| SeatError::Unavailable)?;
                run(&state.ledger)
            }
            Source::Managed(store, network) => store
                .read(|tx| Ok(run(&load(tx, *network)?)))
                .map_err(|e| self.unavailable(e))?,
        };
        self.result(outcome)
    }

    fn write<T>(
        &self,
        action: impl FnOnce(&mut Ledger, Context<'_>, Timestamp) -> ResultSeat<T>,
    ) -> ResultSeat<T> {
        let run = |ledger: &mut Ledger, context: Context<'_>, now| {
            ledger.expire(now);
            let result = action(ledger, context, now);
            if let Some(metrics) = &self.metrics {
                metrics.refresh(ledger, now);
            }
            result
        };
        let outcome = match &*self.source {
            Source::Standalone(state) => {
                let mut state = state.lock().map_err(|_| SeatError::Unavailable)?;
                let Local { ledger, inputs } = &mut *state;
                run(ledger, Context::Standalone(inputs), (self.clock)())
            }
            Source::Managed(store, network) => store
                .write(|tx| {
                    let mut ledger = load(tx, *network)?;
                    let mut pending = None;
                    let now = (self.clock)();
                    let result = run(
                        &mut ledger,
                        Context::Managed(tx, *network, &self.cache, &mut pending),
                        now,
                    );
                    if result.is_ok() {
                        if let Some(queues) = pending {
                            queues.commit(tx, *network, now)?;
                        }
                        tx.put(LEDGER, network, &ledger, None)?;
                    } else if matches!(result, Err(SeatError::Unavailable))
                        && ledger.available().is_ok()
                    {
                        // Failed reads of related tables are also a partition.
                        // A deliberate suspension is already fenced durably.
                        let _ = self.failures.compare_exchange(
                            0,
                            1,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                    }
                    Ok(result)
                })
                .map_err(|e| self.unavailable(e))?,
        };
        self.result(outcome)
    }

    /// A storage or commit failure requires reconciliation of the live
    /// inventory. An explicit suspension always requires an explicit resume.
    pub fn needs_reconciliation(&self) -> bool {
        self.failures.load(Ordering::Acquire) != 0
    }

    fn connected(&self) -> ResultSeat<()> {
        if self.needs_reconciliation() {
            Err(SeatError::Unavailable)
        } else {
            Ok(())
        }
    }

    /// Used before taking new ownership, including admission to limbo.
    pub fn available(&self) -> ResultSeat<()> {
        self.connected()?;
        self.read(|ledger, _| ledger.available())
    }

    /// Reject new commitments. Existing sessions need no authority calls to play.
    pub fn suspend(&self) -> ResultSeat<()> {
        self.write(|ledger, _, _| {
            ledger.suspend();
            Ok(())
        })
    }

    /// Reopen only on an exact, reconciled inventory from the surviving edges.
    pub fn resume(&self, confirmed: &[Claim]) -> ResultSeat<()> {
        self.restore(confirmed, false)
    }

    /// Retry after an I/O failure. Never clear a manual suspension.
    pub fn resume_after_failure(&self, confirmed: &[Claim]) -> ResultSeat<()> {
        self.restore(confirmed, true)
    }

    fn restore(&self, confirmed: &[Claim], automatic: bool) -> ResultSeat<()> {
        let failures = self.failures.load(Ordering::Acquire);
        self.write(|ledger, context, now| {
            if automatic {
                ledger.available()?;
            }
            for claim in confirmed {
                context.validate_lifetime(ledger, claim, now)?;
            }
            ledger.resume(confirmed, now)
        })?;
        self.failures
            .compare_exchange(failures, 0, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| SeatError::Unavailable)?;
        if let Some(metrics) = &self.metrics {
            metrics.reconciled();
        }
        Ok(())
    }

    /// Recover the bundled single edge after process restart. The previous
    /// listener and all its sockets have closed. No other edge may share this
    /// installation when this method is used.
    pub fn recover_local_edge(&self) -> ResultSeat<()> {
        let failures = self.failures.load(Ordering::Acquire);
        self.write(|ledger, mut context, now| {
            context.with_queues(|policy, book| book.restart(policy, now))?;
            let limits = context.limits()?;
            let last_seen = context.last_seen()?.map(|t| t.min(now));
            let active: Vec<_> = ledger
                .claims(now)
                .map(|(c, state)| (c.clone(), state))
                .collect();
            for (claim, status) in active {
                match status {
                    Status::Occupied => match last_seen {
                        Some(seen) => ledger.edge_lost(&claim, limits, seen)?,
                        None => ledger.release(&claim, now)?,
                    },
                    Status::Grant => {}
                    _ => {
                        ledger.reconcile(&claim, None, now)?;
                    }
                }
            }
            // A restart proves the old sockets are closed. It does not
            // authorize reopening a deliberately suspended installation.
            if ledger.available().is_err() {
                ledger.expire(now);
                Ok(())
            } else {
                ledger.resume(&[], now)
            }
        })?;
        self.failures
            .compare_exchange(failures, 0, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| SeatError::Unavailable)?;
        Ok(())
    }

    /// When the edge last reported live players. After a restart this is the
    /// best known end of the connections that the old process still had.
    pub fn last_seen(&self) -> ResultSeat<Option<Timestamp>> {
        match &*self.source {
            Source::Managed(store, network) => store
                .read(|tx| Ok(tx.get(EDGE_SEEN, network)?.map(|row| row.value)))
                .map_err(|e| self.unavailable(e)),
            Source::Standalone(state) => Ok(state
                .lock()
                .map_err(|_| SeatError::Unavailable)?
                .inputs
                .edge_seen),
        }
    }

    /// Update metrics and reap idle expiries. Avoid a store write while idle.
    pub fn refresh(&self) -> ResultSeat<()> {
        if !self.needs_reconciliation()
            && let Source::Managed(store, network) = &*self.source
        {
            crate::queues::run_once(store, *network, (self.clock)())
                .map_err(|e| self.unavailable(e))?;
        }
        let (expired, occupied) = self.read(|ledger, now| {
            Ok((
                ledger.has_expired(now),
                ledger.claims(now).any(|(_, s)| s == Status::Occupied),
            ))
        })?;
        if expired {
            self.write(|_, _, _| Ok(()))?;
        }
        if occupied && !self.needs_reconciliation() {
            match &*self.source {
                Source::Managed(store, network) => store
                    .write(|tx| {
                        tx.put(EDGE_SEEN, network, &(self.clock)(), None)?;
                        Ok(())
                    })
                    .map_err(|e| self.unavailable(e))?,
                Source::Standalone(state) => {
                    state
                        .lock()
                        .map_err(|_| SeatError::Unavailable)?
                        .inputs
                        .edge_seen = Some((self.clock)());
                }
            }
        }
        Ok(())
    }

    /// Inspect live charges without exposing identity material.
    pub fn inspect(&self) -> ResultSeat<Inspection> {
        self.read(|ledger, now| Ok(ledger.inspect(now)))
    }

    /// Trusted coordinator recovery only. These claims carry private
    /// session bindings. Never publish them to the directory or to players.
    pub fn active_claims(&self) -> ResultSeat<Vec<(Claim, Status)>> {
        self.read(|ledger, now| {
            Ok(ledger
                .claims(now)
                .map(|(claim, state)| (claim.clone(), state))
                .collect())
        })
    }

    /// Look up a possible reconnect destination before policy evaluation.
    pub fn grant(&self, player: PlayerId) -> ResultSeat<Option<Target>> {
        self.connected()?;
        self.read(|ledger, now| {
            ledger.available()?;
            Ok(ledger.grant(player, now))
        })
    }

    /// Non-binding pressure overlay for ranking, excluding this player's own grant.
    pub fn pressure(&self, player: PlayerId) -> ResultSeat<Pressure> {
        self.connected()?;
        self.read(|ledger, now| {
            ledger.available()?;
            Ok(ledger.pressure(&[player], now))
        })
    }

    /// Redeem the claim once, before the runtime can prepare an arrival.
    pub fn redeem(&self, claim: &Claim) -> ResultSeat<()> {
        self.write(|ledger, context, now| {
            self.connected()?;
            context.validate(ledger, claim, claim.member.epoch, now)?;
            ledger.redeem(claim, now)
        })
    }

    /// Confirm only after the destination proves arrival. Recheck the epoch
    /// that the session registry installed at the transfer barrier.
    pub fn confirm(&self, claim: &Claim, epoch: SessionEpoch) -> ResultSeat<()> {
        self.write(|ledger, mut context, now| {
            self.connected()?;
            if ledger.status(claim, now) != Status::Occupied {
                context.validate(ledger, claim, epoch, now)?;
            }
            ledger.confirm(claim, epoch, now)?;
            context.queue_settled(claim, true)?;
            context.seen(now)
        })
    }

    /// Release a failed hold or a confirmed departure.
    pub fn release(&self, claim: &Claim) -> ResultSeat<()> {
        self.write(|ledger, mut context, now| {
            ledger.release(claim, now)?;
            context.queue_settled(claim, false)
        })
    }

    /// Convert one established attachment into a reconnect grant.
    pub fn edge_lost(&self, claim: &Claim) -> ResultSeat<()> {
        self.edge_lost_at(claim, (self.clock)())
    }

    /// Retire the exact socket at the original loss time, even if the
    /// transaction had to wait for the control store to become reachable.
    pub fn edge_lost_at(&self, claim: &Claim, lost_at: Timestamp) -> ResultSeat<()> {
        self.write(|ledger, context, now| {
            // Count only the first loss of a confirmed socket. A replay
            // sees a reconnect grant or a released claim, even with no grace.
            let occupied = ledger.status(claim, now) == Status::Occupied;
            ledger.edge_lost(claim, context.limits()?, lost_at.min(now))?;
            ledger.expire(now);
            if occupied && let Context::Managed(tx, network, ..) = context {
                losses::record(tx, network, &claim.target).map_err(|_| SeatError::Unavailable)?;
            }
            Ok(())
        })
    }

    /// Fence a pending claim until its exact outcome is resolved.
    pub fn uncertain(&self, claim: &Claim) -> ResultSeat<()> {
        self.write(|ledger, _, now| ledger.uncertain(claim, now))
    }

    /// Resolve a dropped acknowledgement by claim, with verified arrival
    /// evidence or a definitive absence after closing the destination link.
    pub fn reconcile(&self, claim: &Claim, arrived: Option<SessionEpoch>) -> ResultSeat<Status> {
        let status = self.write(|ledger, mut context, now| {
            if let Some(epoch) = arrived
                && ledger.status(claim, now) != Status::Occupied
            {
                context.validate(ledger, claim, epoch, now)?;
            }
            let status = ledger.reconcile(claim, arrived, now)?;
            context.queue_settled(claim, status == Status::Occupied)?;
            if arrived.is_some() {
                context.seen(now)?;
            }
            Ok(status)
        })?;
        if let Some(metrics) = &self.metrics {
            metrics.reconciled();
        }
        Ok(status)
    }

    /// Read the exact state without consulting heartbeat counts.
    pub fn status(&self, claim: &Claim) -> ResultSeat<Status> {
        self.read(|ledger, now| Ok(ledger.status(claim, now)))
    }
}

impl Context<'_> {
    fn last_seen(&self) -> ResultSeat<Option<Timestamp>> {
        match self {
            Self::Standalone(inputs) => Ok(inputs.edge_seen),
            Self::Managed(tx, network, ..) => tx
                .get(EDGE_SEEN, network)
                .map(|r| r.map(|row| row.value))
                .map_err(|_| SeatError::Unavailable),
        }
    }

    fn seen(&mut self, now: Timestamp) -> ResultSeat<()> {
        match self {
            Self::Standalone(inputs) => inputs.edge_seen = Some(now),
            Self::Managed(tx, network, ..) => {
                tx.put(EDGE_SEEN, network, &now, None)
                    .map_err(|_| SeatError::Unavailable)?;
            }
        }
        Ok(())
    }

    fn limits(&self) -> ResultSeat<Limits> {
        match self {
            Self::Standalone(inputs) => Ok(inputs.limits),
            Self::Managed(tx, network, ..) => limits::load(&**tx, *network)
                .map(|r| r.limits)
                .map_err(|_| SeatError::Unavailable),
        }
    }

    /// Refuse a request ID outside the replay window, else return the digest
    /// committed under it.
    fn receipt(
        &self,
        id: RequestId,
        limits: &Limits,
        now: Timestamp,
    ) -> ResultSeat<Option<[u8; 32]>> {
        match self {
            Self::Standalone(inputs) => inputs.receipts.get(id, limits, now),
            Self::Managed(tx, network, ..) => receipts::get(&**tx, *network, id, limits, now),
        }
    }

    /// Record a committed request ID and prune expired receipts.
    fn remember(
        &mut self,
        id: RequestId,
        fingerprint: [u8; 32],
        limits: &Limits,
        now: Timestamp,
    ) -> ResultSeat<()> {
        match self {
            Self::Standalone(inputs) => inputs.receipts.insert(id, fingerprint, limits, now),
            Self::Managed(tx, network, ..) => {
                receipts::insert(tx, *network, id, fingerprint, limits, now)
            }
        }
    }

    fn destination(&self, claim: &Claim, now: Timestamp) -> ResultSeat<Replica> {
        let target = &claim.target;
        let replica = match self {
            Self::Standalone(local) => local.directory.get(&target.replica).map(|(r, _)| r.clone()),
            Self::Managed(tx, network, cache, _) => cache
                .get(&**tx, *network, now)?
                .replicas
                .get(&target.replica)
                .cloned(),
        };
        replica
            .filter(|r| r.generation == target.generation)
            .ok_or(SeatError::Stale)
    }

    fn validate_lifetime(&self, ledger: &Ledger, claim: &Claim, now: Timestamp) -> ResultSeat<()> {
        let replica = self.destination(claim, now)?;
        let seconds =
            u64::try_from(now.into_jiff().as_second()).map_err(|_| SeatError::Unavailable)?;
        if !replica.online
            || replica.failed
            || replica.lease_until.is_some_and(|end| end <= seconds)
        {
            return Err(SeatError::Stale);
        }
        if let Self::Managed(tx, network, ..) = self {
            let (purpose, epoch) = ledger.binding(claim, now)?;
            verify_session(
                &**tx,
                *network,
                Member {
                    epoch,
                    ..claim.member
                },
                &replica,
                check(purpose),
                now,
            )?;
        }
        Ok(())
    }

    fn validate(
        &self,
        ledger: &Ledger,
        claim: &Claim,
        epoch: SessionEpoch,
        now: Timestamp,
    ) -> ResultSeat<()> {
        let dest = self.destination(claim, now)?;
        let revision = match self {
            Self::Managed(tx, network, cache, _) => {
                if claim.placement.is_some()
                    && !crate::queues::load(&**tx, *network)
                        .map_err(|_| SeatError::Unavailable)?
                        .valid_match(tx, *network, ledger, claim, now)
                {
                    return Err(SeatError::Stale);
                }
                verify_session(
                    &**tx,
                    *network,
                    Member {
                        epoch,
                        ..claim.member
                    },
                    &dest,
                    check(ledger.binding(claim, now)?.0),
                    now,
                )?;
                cache.get(&**tx, *network, now)?.policy.revision()
            }
            Self::Standalone(local) => local.policy.revision(),
        };
        ledger.validate(claim, &dest, revision, now)
    }
}

pub(crate) fn verify_session(
    tx: &impl ReadTransaction,
    network: NetworkId,
    member: Member,
    dest: &Replica,
    check: Check,
    now: Timestamp,
) -> ResultSeat<()> {
    let group = dest.group.parse().map_err(|_| SeatError::Ineligible)?;
    let server = dest.replica.parse().map_err(|_| SeatError::Ineligible)?;
    let player = member.reference.ok_or(SeatError::Stale)?;
    let allowed = atoll_social::admission_allowed(
        tx,
        network,
        player,
        member.epoch,
        (group, server),
        check,
        now,
    )
    .map_err(|_| SeatError::Unavailable)?;
    if !allowed {
        return Err(SeatError::Ineligible);
    }
    Ok(())
}

fn check(purpose: Purpose) -> Check {
    match purpose {
        Purpose::Join => Check::Login,
        Purpose::Reconnect => Check::Reconnect,
        Purpose::Fallback => Check::Fallback,
        Purpose::StaffMove => Check::StaffTransfer,
        Purpose::QuickJoin => Check::QuickJoin,
        Purpose::PartyMove => Check::PartyMove,
        Purpose::Follow => Check::Follow,
    }
}
