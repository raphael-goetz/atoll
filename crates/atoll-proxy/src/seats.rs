//! Keep store transactions off socket workers. Every successful allocation
//! returns an owned guard, including when a login deadline cancels the caller
//! while an allocation is still running on a blocking worker.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use atoll_control::admission::{Authority, Candidate};
use atoll_routing::{
    CompiledPolicy, RouteRequest,
    seats::{Claim, Member, RequestId, ReservationId, SeatError, Status},
};
use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::spawn_blocking,
};

use crate::{
    Backend, Proxy, ProxyError, SwitchHandle,
    sanctions::{Network, Operation},
};

#[derive(Default)]
struct Retirements {
    writers: HashMap<PlayerId, watch::Sender<usize>>,
    // At most one entry per unresolved claim. A player with unfinished
    // cleanup cannot allocate again, including during an immediate retry.
    failed: HashMap<(PlayerId, ReservationId), Retirement>,
}

#[derive(Clone)]
pub(super) struct Seats {
    pub(crate) network: Option<Network>,
    authority: Authority,
    pending: Arc<Mutex<Retirements>>,
    releases: Arc<Semaphore>,
    hosted: bool,
}

struct Writer(Seats, PlayerId);

impl Drop for Writer {
    fn drop(&mut self) {
        let mut pending = self.0.pending();
        if let Some(sender) = pending.writers.get(&self.1) {
            sender.send_modify(|count| *count -= 1);
            if *sender.borrow() == 0 {
                pending.writers.remove(&self.1);
            }
        }
    }
}

impl Seats {
    pub(super) fn new(authority: Authority, limit: usize) -> Self {
        Self {
            network: None,
            authority,
            pending: Arc::default(),
            // A move can hold the old and new seat, or a ticket and a seat.
            // Reserve extra room for a burst of slow departures.
            releases: Arc::new(Semaphore::new(limit * 2 + 32)),
            hosted: false,
        }
    }

    /// Seats on engines inside this process. Nothing about them reaches the
    /// network's authority, and they end with the process.
    pub(super) fn hosted(limit: usize) -> Self {
        Self {
            hosted: true,
            ..Self::new(Authority::standalone(), limit)
        }
    }

    // Reserve room before asking for a durable attachment. Drop cannot await
    // capacity, and it must never discard an already granted release.
    pub(super) fn release_slot(&self) -> Result<OwnedSemaphorePermit, SeatError> {
        self.releases
            .clone()
            .try_acquire_owned()
            .map_err(|_| SeatError::Unavailable)
    }

    fn cleanup(
        &self,
        slot: Option<OwnedSemaphorePermit>,
        remote: Operation,
        local: impl FnOnce(&Authority) -> Result<(), SeatError> + Send + 'static,
        finish: impl FnOnce(Result<(), SeatError>) + Send + 'static,
    ) {
        if !self.managed() && self.network.is_none() {
            finish(local(&self.authority));
            return;
        }
        let seats = self.clone();
        tokio::spawn(async move {
            static WORKERS: Semaphore = Semaphore::const_new(8);
            let Ok(worker) = WORKERS.acquire().await else {
                finish(Err(SeatError::Unavailable));
                return;
            };
            if let Some(network) = seats.network {
                let _slot = slot;
                finish(network.call(remote).await);
            } else {
                let result = spawn_blocking(move || {
                    let _capacity = (slot, worker);
                    local(&seats.authority)
                })
                .await;
                finish(result.unwrap_or(Err(SeatError::Unavailable)));
            }
        });
    }

    pub(super) fn detach(
        &self,
        key: atoll_control::queues::Attachment,
        retain: bool,
        slot: OwnedSemaphorePermit,
    ) {
        self.cleanup(
            Some(slot),
            Operation::Leave { key, retain },
            move |authority| authority.leave_queue(key, retain),
            |result| {
                if let Err(reason) = result {
                    tracing::warn!(?reason, "Queue cleanup deferred until lease expiry");
                }
            },
        );
    }

    pub(super) fn managed(&self) -> bool {
        self.network
            .as_ref()
            .map_or_else(|| self.authority.is_managed(), Network::managed)
    }

    fn pending(&self) -> MutexGuard<'_, Retirements> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn writer(&self, player: PlayerId) -> Writer {
        self.pending()
            .writers
            .entry(player)
            .or_insert_with(|| watch::channel(0).0)
            .send_modify(|count| *count += 1);
        Writer(self.clone(), player)
    }

    /// Dropping the relay detaches the worker. Keep the writer with the
    /// result, after the seat in drop order, so fallback never sees a gap
    /// between the outstanding reservation and retirement of a late seat.
    async fn own_reservation(
        &self,
        player: PlayerId,
        work: impl Future<Output = Result<Seat, SeatError>> + Send + 'static,
    ) -> Result<Seat, SeatError> {
        let writer = self.writer(player);
        let (result, _writer) = tokio::spawn(async move { (work.await, writer) })
            .await
            .map_err(|_| SeatError::Unavailable)?;
        result
    }

    /// Retry exact failed departures before presenting this listener's
    /// surviving attachments. Only a storage failure is auto-recoverable.
    /// An incomplete inventory keeps a shared authority fenced.
    pub(super) async fn refresh(&self, switches: SwitchHandle) -> Result<(), SeatError> {
        let seats = self.clone();
        if let Some(network) = &self.network {
            let failed: Vec<_> = self.pending().failed.values().cloned().collect();
            for entry in failed {
                let key = entry.key();
                network.call::<()>(Operation::Retire(entry)).await?;
                self.pending().failed.remove(&key);
            }
            return network.refresh(&switches).await;
        }
        self.run(move |authority| {
            authority.refresh()?;
            let failed: Vec<_> = seats.pending().failed.values().cloned().collect();
            for entry in failed {
                entry.apply(authority)?;
                seats.pending().failed.remove(&entry.key());
            }
            if authority.needs_reconciliation() {
                let occupied = switches.occupied_in(seats.hosted);
                {
                    let pending = seats.pending();
                    if !pending.writers.is_empty() || !pending.failed.is_empty() {
                        return Err(SeatError::Uncertain);
                    }
                }
                authority.resume_after_failure(&occupied)?;
            }
            Ok(())
        })
        .await
    }

    pub(super) async fn request<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        remote: impl FnOnce() -> Operation,
        local: impl FnOnce(&Authority) -> Result<T, SeatError> + Send + 'static,
    ) -> Result<T, SeatError> {
        if let Some(network) = &self.network {
            return network.call(remote()).await;
        }
        self.run(local).await
    }

    pub(super) async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Authority) -> Result<T, SeatError> + Send + 'static,
    ) -> Result<T, SeatError> {
        if self.managed() {
            let authority = self.authority.clone();
            static REQUESTS: Semaphore = Semaphore::const_new(16);
            let permit = REQUESTS
                .acquire()
                .await
                .map_err(|_| SeatError::Unavailable)?;
            spawn_blocking(move || {
                let _permit = permit;
                operation(&authority)
            })
            .await
            .map_err(|_| SeatError::Unavailable)?
        } else {
            operation(&self.authority)
        }
    }

    /// A failed configuration can immediately start fallback. Await the
    /// previous release or reconciliation for this player alone.
    pub(super) async fn settled(&self, player: PlayerId) -> Result<(), ProxyError> {
        loop {
            let mut pending = {
                let state = self.pending();
                if state.failed.keys().any(|(id, _)| *id == player) {
                    return Err(ProxyError::Backend);
                }
                let Some(writer) = state.writers.get(&player) else {
                    return Ok(());
                };
                writer.subscribe()
            };
            let _ = pending.wait_for(|count| *count == 0).await;
        }
    }
}

impl Proxy {
    pub(super) async fn reserve(
        &self,
        id: RequestId,
        member: Member,
        route: &RouteRequest,
        backend: &Backend,
        policy: Arc<CompiledPolicy>,
        reclaim: bool,
    ) -> Result<Seat, SeatError> {
        let seats = if backend.hosted {
            self.hosted.clone()
        } else {
            self.seats.clone()
        };
        let slot = seats.release_slot()?;
        let budget = self
            .packs
            .as_ref()
            .filter(|_| backend.release.is_some())
            .map_or(std::time::Duration::ZERO, |packs| packs.timeout);
        if let Some(network) = seats.network.clone() {
            let target = backend.candidate().target();
            let request = Operation::Reserve {
                order: network.hold_order()?,
                id,
                member,
                route: Box::new(route.clone()),
                target: target.clone(),
                reclaim,
                budget,
            };
            let owner = seats.clone();
            return seats
                .own_reservation(member.player, async move {
                    let claim: Claim = network.call(request).await?;
                    if claim.member != member || claim.target != target {
                        return Err(SeatError::Stale);
                    }
                    Ok(Seat {
                        release: Some(slot),
                        seats: owner,
                        claim,
                        end: End::Release,
                    })
                })
                .await;
        }
        let route = route.clone();
        let replica = backend.candidate();
        let includes_local = backend.includes_local;
        let authority = seats.clone();
        authority
            .run(move |authority| {
                let claim = authority.reserve_routed_with_packs(
                    id,
                    member,
                    &route,
                    Candidate {
                        replica: &replica,
                        includes_local,
                        policy,
                        reclaim,
                    },
                    budget,
                )?;
                Ok(Seat {
                    release: Some(slot),
                    seats,
                    claim,
                    end: End::Release,
                })
            })
            .await
    }

    /// Share a control-plane admission authority across listeners. The default
    /// standalone authority serves a single listener with a static directory.
    #[must_use]
    pub fn with_authority(mut self, authority: Authority) -> Self {
        if self.seats.network.is_none() {
            self.seats = Seats::new(
                authority.with_metrics(self.metrics.seats.clone()),
                self.config.max_connections,
            );
        }
        self
    }

    pub(super) async fn check_authority(&self) -> Result<(), ProxyError> {
        self.seats
            .request(|| Operation::Available, Authority::available)
            .await
            .map_err(|_| ProxyError::Backend)
    }
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) enum End {
    Release,
    Reconcile,
    EdgeLost,
}

pub(super) struct Seat {
    seats: Seats,
    release: Option<OwnedSemaphorePermit>,
    pub(super) claim: Claim,
    end: End,
}

impl Seat {
    /// Whether a runtime of the control plane must prove this arrival.
    pub(super) fn managed(&self) -> bool {
        self.seats.managed()
    }

    /// A confirmed occupant no longer has an arrival deadline. Directory
    /// changes may trigger a live pack replacement much later in play.
    pub(super) fn expired(&self) -> bool {
        !matches!(self.end, End::EdgeLost) && Timestamp::now() >= self.claim.expires_at
    }

    pub(super) async fn redeem(&self) -> Result<(), ProxyError> {
        let claim = self.claim.clone();
        self.seats
            .request(
                || Operation::Redeem(self.claim.clone()),
                move |authority| authority.redeem(&claim),
            )
            .await
            .map_err(|_| ProxyError::Backend)
    }

    /// From this point the destination may have attached the player. Loss
    /// of the acknowledgement requires an ID lookup before another attempt.
    pub(super) fn entering(&mut self) {
        self.end = End::Reconcile;
    }

    /// Keep the refusal: only an ineligible destination can become eligible
    /// again, with the server's next report.
    pub(super) fn confirm(
        &self,
        epoch: SessionEpoch,
    ) -> impl Future<Output = Result<(), SeatError>> + use<> {
        let (seats, claim) = (self.seats.clone(), self.claim.clone());
        async move {
            let remote = claim.clone();
            seats
                .request(
                    || Operation::Confirm {
                        claim: remote,
                        epoch,
                    },
                    move |authority| authority.confirm(&claim, epoch),
                )
                .await
        }
    }

    pub(super) fn established(&mut self) {
        self.end = End::EdgeLost;
    }

    /// A switch, a sanction or a backend failure is a known departure.
    /// Only losing the client/edge can create a reconnect grant.
    pub(super) fn departing(&mut self) {
        if matches!(self.end, End::EdgeLost) {
            self.end = End::Release;
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Retirement {
    pub(crate) claim: Claim,
    pub(crate) end: End,
    pub(crate) at: Timestamp,
}

impl Retirement {
    fn key(&self) -> (PlayerId, ReservationId) {
        (self.claim.member.player, self.claim.reservation)
    }

    pub(crate) fn apply(&self, authority: &Authority) -> Result<(), SeatError> {
        let claim = &self.claim;
        match self.end {
            End::EdgeLost if authority.is_managed() => authority.edge_lost_at(claim, self.at),
            End::EdgeLost => authority.edge_lost(claim),
            End::Release => authority.release(claim),
            End::Reconcile => {
                // The server link and any unacknowledged runtime proof have
                // closed. A lost commit reply may still have left an occupant.
                if matches!(authority.status(claim)?, Status::Redeemed) {
                    authority.uncertain(claim)?;
                }
                if authority.reconcile(claim, None)? == Status::Occupied {
                    authority.release(claim)?;
                }
                Ok(())
            }
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let seats = self.seats.clone();
        let retirement = Retirement {
            claim: self.claim.clone(),
            // A hosted engine has no reconnect: a returning player starts in
            // a lobby, so a lost connection keeps no seat for them.
            end: match self.end {
                End::EdgeLost if self.seats.hosted => End::Release,
                end => end,
            },
            at: Timestamp::now(),
        };
        let player = self.claim.member.player;
        let job = retirement.clone();
        let writer = seats.writer(player);
        let cleanup = move |result: Result<(), SeatError>| {
            if let Err(reason) = result {
                seats.pending().failed.insert(retirement.key(), retirement);
                tracing::warn!(?reason, "Seat retirement requires reconciliation");
            }
            drop(writer);
        };
        if !self.seats.managed() && self.seats.network.is_none() {
            cleanup(job.apply(&self.seats.authority));
            return;
        }

        self.seats.cleanup(
            self.release.take(),
            Operation::Retire(job.clone()),
            move |authority| job.apply(authority),
            cleanup,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MojangVerifier, Profile, ProxyConfig, StaticDirectory};
    use atoll_routing::{
        Purpose,
        seats::{Allocation, Ledger, Limits},
    };
    use atoll_store::{Storage, Store, Table, WriteTransaction};
    use atoll_types::{GroupId, InstanceId, NetworkId};
    use serde_json::Value;
    use std::net::Ipv4Addr;
    use uuid::Uuid;

    #[tokio::test]
    async fn fallback_waits_for_a_cancelled_reservation_and_its_late_release() -> anyhow::Result<()>
    {
        let seats = Seats::new(Authority::standalone(), 1);
        let member = Member {
            player: PlayerId(Uuid::from_u128(42)),
            epoch: SessionEpoch::generate(),
            reference: None,
        };
        let replica = Backend::ready("test", 1, (Ipv4Addr::LOCALHOST, 25565).into(), 1).candidate();
        let reserve = || {
            seats.authority.reserve(
                RequestId::generate(),
                member,
                &RouteRequest::default(),
                &replica,
                false,
            )
        };
        let late = Seat {
            release: Some(seats.release_slot()?),
            seats: seats.clone(),
            claim: reserve()?,
            end: End::Release,
        };
        let (started, committed) = tokio::sync::oneshot::channel();
        let (reply, receive) = tokio::sync::oneshot::channel();
        let work = async move {
            let _ = started.send(());
            receive.await.map_err(|_| SeatError::Unavailable)?;
            Ok(late)
        };
        // The old server dies while the new reservation is in flight.
        tokio::select! {
            _ = seats.own_reservation(member.player, work) => panic!("early reservation reply"),
            result = committed => result?,
        }
        assert!(seats.pending().writers.contains_key(&member.player));
        assert_eq!(seats.authority.inspect()?.held, 1);
        assert!(reply.send(()).is_ok());
        seats.settled(member.player).await?;
        assert_eq!(seats.authority.inspect()?.held, 0);
        seats.authority.release(&reserve()?)?;
        Ok(())
    }

    #[tokio::test]
    async fn stalled_cleanup_holds_its_slot_until_the_write_ends() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().to_owned();
        let db = spawn_blocking(move || Store::open(path)).await??;
        let mut seats = Seats::new(Authority::managed(db, NetworkId::generate()), 1);
        seats.releases = Arc::new(Semaphore::new(1));
        let (started, running) = tokio::sync::oneshot::channel();
        let (finish, release) = tokio::sync::oneshot::channel();
        let (complete, completed) = tokio::sync::oneshot::channel();
        seats.cleanup(
            Some(seats.release_slot()?),
            Operation::Available,
            move |_| {
                let _ = started.send(());
                release.blocking_recv().map_err(|_| SeatError::Unavailable)
            },
            move |result| {
                let _ = complete.send(result);
            },
        );
        running.await?;
        assert!(matches!(seats.release_slot(), Err(SeatError::Unavailable)));
        assert!(finish.send(()).is_ok());
        completed.await??;
        assert!(seats.release_slot().is_ok());
        Ok(())
    }

    /// A temporary unreadable row exercises the real store error path without
    /// modifying the production store or guessing whether a write committed.
    #[tokio::test]
    async fn recovery_retries_failed_retirements_and_requires_the_live_inventory()
    -> anyhow::Result<()> {
        const ROW: Table<NetworkId, Value> = Table::new("control.seats", 1);
        let dir = tempfile::tempdir()?;
        let path = dir.path().to_owned();
        let db = spawn_blocking(move || Store::open(path)).await??;
        let network = NetworkId::generate();
        let install = async |value: Value| -> anyhow::Result<()> {
            let store = db.clone();
            spawn_blocking(move || {
                store.write(|tx| {
                    tx.put(ROW, &network, &value, None)?;
                    Ok(())
                })
            })
            .await??;
            Ok(())
        };
        let seats = Seats::new(Authority::managed(db.clone(), network), 2);
        let switches = SwitchHandle::default();
        let now = Timestamp::now();
        let replica =
            Backend::ready("lobby", 1, (Ipv4Addr::LOCALHOST, 25566).into(), 2).candidate();
        let mut ledger = Ledger::default();
        let mut prepare = |id| -> anyhow::Result<Claim> {
            let member = Member {
                player: PlayerId(Uuid::from_u128(id)),
                epoch: SessionEpoch::generate(),
                reference: None,
            };
            let claim = ledger
                .allocate(
                    Allocation {
                        members: &[member],
                        route: &RouteRequest::default(),
                        policy: &CompiledPolicy::default(),
                        replica: &replica,
                        includes_local: true,
                        limits: Limits::default(),
                    },
                    std::iter::once((&replica, true)),
                    now,
                )?
                .remove(0);
            ledger.redeem(&claim, now)?;
            Ok(claim)
        };
        let failed = prepare(1)?;
        let other = prepare(2)?;
        ledger.confirm(&other, other.member.epoch, now)?;
        install(Value::Null).await?;
        let player = failed.member.player;
        drop(Seat {
            release: Some(seats.release_slot()?),
            seats: seats.clone(),
            claim: failed,
            end: End::Reconcile,
        });
        assert!(seats.settled(player).await.is_err());
        assert_eq!(seats.pending().failed.len(), 1);
        assert!(seats.authority.needs_reconciliation());
        assert_eq!(
            seats.refresh(switches.clone()).await,
            Err(SeatError::Unavailable)
        );
        install(serde_json::to_value(ledger)?).await?;

        // The uncertain claim is resolved by ID. The other player has not
        // reported a departure and is absent from this listener's inventory.
        assert_eq!(seats.refresh(switches.clone()).await, Err(SeatError::Stale));
        seats.settled(player).await?;
        let state = seats.run(Authority::inspect).await?;
        assert_eq!((state.held, state.occupied), (0, 1));
        assert!(seats.authority.needs_reconciliation());
        seats
            .run(move |authority| authority.release(&other))
            .await?;
        seats.refresh(switches.clone()).await?;
        seats.run(Authority::available).await?;
        assert!(!seats.authority.needs_reconciliation());

        seats.run(Authority::suspend).await?;
        seats.refresh(switches).await?;
        assert_eq!(
            seats.run(Authority::available).await,
            Err(SeatError::Unavailable)
        );
        Ok(())
    }

    /// The network's ledger is unreadable for the whole test, so any use of
    /// it would fail the hosted seat and demand a reconciliation.
    #[tokio::test]
    async fn a_hosted_seat_never_touches_the_networks_authority() -> anyhow::Result<()> {
        const ROW: Table<NetworkId, Value> = Table::new("control.seats", 1);
        let dir = tempfile::tempdir()?;
        let path = dir.path().to_owned();
        let network = NetworkId::generate();
        let store = spawn_blocking(move || -> anyhow::Result<Store> {
            let store = Store::open(path)?;
            store.write(|tx| {
                tx.put(ROW, &network, &Value::Null, None)?;
                Ok(())
            })?;
            Ok(store)
        })
        .await??;
        let instance = InstanceId::generate();
        let hosted = Backend::hosted(
            GroupId::generate(),
            instance,
            1,
            (Ipv4Addr::LOCALHOST, 25567).into(),
            1,
        );
        let proxy = Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(vec![Backend::ready(
                "lobby",
                1,
                (Ipv4Addr::LOCALHOST, 25566).into(),
                2,
            )])?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?
        .with_authority(Authority::managed(store, network));
        let mut session = proxy.switches().register(&Profile::offline("Builder"))?;
        let member = session.member()?;
        let route = RouteRequest {
            instance: Some(instance.to_string()),
            purpose: Purpose::StaffMove,
            ..Default::default()
        };
        let reserve = || {
            proxy.reserve(
                RequestId::generate(),
                member,
                &route,
                &hosted,
                Arc::new(CompiledPolicy::default()),
                false,
            )
        };
        let mut seat = reserve().await?;
        assert!(proxy.seats.managed() && !seat.managed());
        // A final refusal reaches the caller as such, so it is not repeated.
        let early = seat.confirm(member.epoch).await;
        assert_eq!(early, Err(SeatError::Stale));
        seat.redeem().await?;
        seat.entering();
        seat.confirm(member.epoch).await?;
        seat.established();
        session.located_in(true);
        session.confirm(Some(&seat.claim));
        assert!(proxy.switches().occupied().is_empty());
        assert_eq!(proxy.switches().occupied_in(true).len(), 1);
        proxy.hosted.refresh(proxy.switches()).await?;
        let state = proxy.hosted.run(Authority::inspect).await?;
        assert_eq!(state.occupied, 1);

        // A lost connection frees the place at once and leaves no grant.
        drop(seat);
        proxy.hosted.settled(member.player).await?;
        let state = proxy.hosted.run(Authority::inspect).await?;
        assert_eq!((state.held, state.occupied), (0, 0));
        assert!(proxy.hosted.authority.grant(member.player)?.is_none());
        assert!(proxy.seats.pending().failed.is_empty());
        assert!(!proxy.seats.authority.needs_reconciliation());
        drop(reserve().await?);
        Ok(())
    }
}
