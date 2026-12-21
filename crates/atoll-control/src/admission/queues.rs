//! Queue operations use the admission authority's clock and writer, including
//! allocation, departure, restart and release of failed handoffs.

use atoll_routing::{
    matchmaking::Facts,
    seats::{Claim, Member, PartyRevision, SeatError},
};
use atoll_store::Storage;
use atoll_types::Timestamp;

use super::{Authority, Context, ResultSeat, Source};
use crate::queues::{self, Attachment, Book, Position, QueuePolicy, QueuePulse, QueueView};

impl Context<'_> {
    pub(super) fn with_queues<T>(
        &mut self,
        action: impl FnOnce(&QueuePolicy, &mut Book) -> T,
    ) -> ResultSeat<T> {
        match self {
            Self::Standalone(inputs) => Ok(action(&inputs.queue_policy, &mut inputs.queue)),
            Self::Managed(tx, network, _) => {
                let settings =
                    queues::settings(&**tx, *network).map_err(|_| SeatError::Unavailable)?;
                let mut book = queues::load(&**tx, *network).map_err(|_| SeatError::Unavailable)?;
                let original = book.clone();
                let result = action(&settings.policy, &mut book);
                if book != original {
                    queues::save(tx, *network, &book).map_err(|_| SeatError::Unavailable)?;
                }
                Ok(result)
            }
        }
    }

    pub(super) fn queue_settled(&mut self, claim: &Claim, arrived: bool) -> ResultSeat<()> {
        self.with_queues(|_, book| {
            book.settled(claim, arrived);
        })
    }
}

impl Authority {
    /// Configure an embedded standalone queue. Managed installations use
    /// queue.settings.set through the operation registry.
    pub fn configure_queues(&self, policy: QueuePolicy) -> ResultSeat<()> {
        policy.validate().map_err(|_| SeatError::Ineligible)?;
        // A standalone edge has no authority for party membership or slots.
        if policy.rooms.iter().any(|room| room.matchmaking.is_some()) {
            return Err(SeatError::Ineligible);
        }
        let Source::Standalone(local) = &*self.source else {
            return Err(SeatError::Ineligible);
        };
        let mut state = local.lock().map_err(|_| SeatError::Unavailable)?;
        if state.inputs.queue.active((self.clock)()) {
            return Err(SeatError::Conflict);
        }
        state.inputs.queue_policy = policy;
        Ok(())
    }

    fn queue_change<T>(
        &self,
        arrival: Option<(Member, &str, Facts)>,
        action: impl FnOnce(&QueuePolicy, &mut Book, Timestamp) -> ResultSeat<T>,
    ) -> ResultSeat<T> {
        self.connected()?;
        match &*self.source {
            Source::Standalone(local) => {
                let mut state = local.lock().map_err(|_| SeatError::Unavailable)?;
                if arrival.is_some() {
                    state.ledger.available()?;
                }
                let now = (self.clock)();
                let super::Local { inputs, ledger } = &mut *state;
                if inputs.queue.connecting() {
                    inputs.queue.reconcile(ledger, now);
                }
                action(&inputs.queue_policy, &mut inputs.queue, now)
            }
            Source::Managed(store, network) => store
                .write(|tx| {
                    let now = (self.clock)();
                    let settings = queues::settings(&*tx, *network)?;
                    let mut party = None;
                    if let Some((member, host, _)) = arrival {
                        let Some(player) = member.reference else {
                            return Ok(Err(SeatError::Stale));
                        };
                        if let Err(error) = super::load(tx, *network)?.available() {
                            return Ok(Err(error));
                        }
                        let group = settings
                            .policy
                            .room(host)
                            .map(|r| r.group)
                            .or(settings.policy.lobby);
                        if settings
                            .policy
                            .room(host)
                            .is_some_and(|room| room.matchmaking.is_some())
                        {
                            party = match atoll_social::waiting_party(
                                tx,
                                *network,
                                player,
                                member.epoch,
                                now,
                            ) {
                                Ok(current) => current.map(|p| PartyRevision {
                                    party: p.party,
                                    revision: p.revision,
                                }),
                                Err(_) => return Ok(Err(SeatError::Ineligible)),
                            };
                        }
                        match atoll_social::waiting_allowed(
                            tx,
                            *network,
                            player,
                            member.epoch,
                            group,
                            now,
                        ) {
                            Ok(true) => {}
                            Ok(false) => return Ok(Err(SeatError::Ineligible)),
                            Err(_) => return Ok(Err(SeatError::Unavailable)),
                        }
                    }
                    let mut book = queues::load(&*tx, *network)?;
                    let original = book.clone();
                    if book.connecting() {
                        book.reconcile(&super::load(tx, *network)?, now);
                    }
                    let result = action(&settings.policy, &mut book, now);
                    if result.is_ok()
                        && let Some((member, _, facts)) = arrival
                    {
                        book.bind(member.player, party, facts);
                    }
                    if book != original {
                        queues::save(tx, *network, &book)?;
                    }
                    Ok(result)
                })
                .map_err(|e| self.unavailable(e))?,
        }
    }

    /// Enroll only after login and limbo authorization. Permissions are
    /// trusted routing facts. The host can select a room, never grant rights.
    pub fn enqueue(
        &self,
        member: Member,
        host: &str,
        permissions: &[String],
    ) -> ResultSeat<Attachment> {
        self.enqueue_with_position(member, host, permissions)
            .map(|(key, _)| key)
    }

    /// Enroll and return any rank already available in the shared snapshot.
    pub fn enqueue_with_position(
        &self,
        member: Member,
        host: &str,
        permissions: &[String],
    ) -> ResultSeat<(Attachment, Position)> {
        self.enqueue_for_match(member, host, permissions, Facts::default())
    }

    /// Enroll with checked ladder, latency and optional manual team facts.
    pub fn enqueue_for_match(
        &self,
        member: Member,
        host: &str,
        permissions: &[String],
        facts: Facts,
    ) -> ResultSeat<(Attachment, Position)> {
        self.queue_change(Some((member, host, facts)), |policy, book, now| {
            let key = book.join(policy, now, member, host, permissions)?;
            let position = book
                .poll(policy, now, &[(key, false)])
                .pop()
                .ok_or(SeatError::Unavailable)??;
            Ok((key, position))
        })
    }

    /// Verify the exact waiting attachment and source session without
    /// granting readiness, changing rank or extending the grace period.
    /// Absence or expiry returns false. A conflicting, live attachment fails.
    pub fn transferable_ticket(&self, key: Attachment, member: Member) -> ResultSeat<bool> {
        self.queue_change(None, |_, book, now| book.transferable(key, member, now))
    }

    /// Refresh the connection lease and return its shared position snapshot.
    pub fn queue_position(&self, key: Attachment, ready: bool) -> ResultSeat<Position> {
        self.queue_positions(&[(key, ready)])?
            .positions
            .pop()
            .ok_or(SeatError::Unavailable)?
    }

    /// Renew all attached tickets and publish a single consistent set of
    /// positions in input order. The proxy uses one transaction per pulse.
    pub fn queue_positions(&self, waiters: &[(Attachment, bool)]) -> ResultSeat<QueuePulse> {
        self.queue_change(None, |policy, book, now| {
            let positions = book.poll(policy, now, waiters);
            let counts = book.counts(now);
            Ok(QueuePulse {
                positions,
                queued: counts.queued,
                connecting: counts.connecting,
                oldest_seconds: counts.oldest_seconds,
            })
        })
    }

    /// End one attachment. A delayed cleanup cannot remove its replacement.
    pub fn leave_queue(&self, key: Attachment, retain: bool) -> ResultSeat<()> {
        self.queue_change(None, |policy, book, now| {
            book.leave(policy, now, key, retain);
            Ok(())
        })
    }

    /// Read the redacted ticket and countdown snapshot without mutating it.
    pub fn inspect_queues(&self) -> ResultSeat<QueueView> {
        match &*self.source {
            Source::Standalone(local) => Ok(local
                .lock()
                .map_err(|_| SeatError::Unavailable)?
                .inputs
                .queue
                .inspect((self.clock)())),
            Source::Managed(store, network) => store
                .read(|tx| Ok(queues::load(tx, *network)?.inspect((self.clock)())))
                .map_err(|e| self.unavailable(e)),
        }
    }
}
