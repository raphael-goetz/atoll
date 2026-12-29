//! Queue operations use the admission authority's clock and writer, including
//! allocation, departure, restart and release of failed handoffs.

use atoll_routing::{
    matchmaking::Facts,
    seats::{Claim, Member, PartyRevision, SeatError},
};
use atoll_store::{Storage, WriteTx};
use atoll_types::{NetworkId, PlayerId, Timestamp};

use super::{Authority, Context, ResultSeat, Source};
use crate::queues::{
    self, Attachment, Book, Entrance, Position, QueuePolicy, QueuePulse, QueueView,
};

// Keep the queue change staged until the seat writer accepts the transition.
// Storage errors here must abort the queue, seat and insights writes together.
pub(super) struct Pending {
    policy: QueuePolicy,
    original: Book,
    book: Book,
    admitted: Option<PlayerId>,
}

impl Pending {
    pub(super) fn commit(
        self,
        tx: &mut WriteTx,
        network: NetworkId,
        now: Timestamp,
    ) -> atoll_store::Result<()> {
        self.book.commit(
            tx,
            network,
            &self.original,
            self.policy.lobby,
            now,
            self.admitted,
        )
    }
}

impl Context<'_> {
    pub(super) fn with_queues<T>(
        &mut self,
        action: impl FnOnce(&QueuePolicy, &mut Book) -> T,
    ) -> ResultSeat<T> {
        match self {
            Self::Standalone(inputs) => Ok(action(&inputs.queue_policy, &mut inputs.queue)),
            Self::Managed(tx, network, _, pending) => {
                let change = match pending {
                    Some(change) => change,
                    None => {
                        let policy = queues::settings(&**tx, *network)
                            .map_err(|_| SeatError::Unavailable)?
                            .policy;
                        let book =
                            queues::load(&**tx, *network).map_err(|_| SeatError::Unavailable)?;
                        pending.insert(Pending {
                            original: book.clone(),
                            book,
                            policy,
                            admitted: None,
                        })
                    }
                };
                Ok(action(&change.policy, &mut change.book))
            }
        }
    }

    pub(super) fn queue_settled(&mut self, claim: &Claim, arrived: bool) -> ResultSeat<()> {
        if self.with_queues(|_, book| book.settled(claim, arrived))?
            && arrived
            && let Self::Managed(_, _, _, Some(change)) = self
        {
            change.admitted = Some(claim.member.player);
        }
        Ok(())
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
        arrival: Option<(Member, &Entrance, Facts)>,
        action: impl FnOnce(&QueuePolicy, &mut Book, Timestamp, &str) -> ResultSeat<T>,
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
                let host = match arrival {
                    Some((member, entrance, _)) => {
                        let lobby = inputs.queue_policy.lobby.is_some();
                        inputs.queue.address(
                            &inputs.queue_policy,
                            now,
                            member.player,
                            entrance,
                            lobby,
                        )?
                    }
                    None => "",
                };
                action(&inputs.queue_policy, &mut inputs.queue, now, host)
            }
            Source::Managed(store, network) => store
                .write(|tx| {
                    let now = (self.clock)();
                    let settings = queues::settings(&*tx, *network)?;
                    let mut book = queues::load(&*tx, *network)?;
                    let mut host = "";
                    let mut party = None;
                    if let Some((member, entrance, _)) = arrival {
                        let Some(player) = member.reference else {
                            return Ok(Err(SeatError::Stale));
                        };
                        let ledger = super::load(tx, *network)?;
                        if let Err(error) = ledger.available() {
                            return Ok(Err(error));
                        }
                        let lobby = matches!(entrance, Entrance::Fallback { .. })
                            && crate::repository::Snapshot::load(tx, *network)?
                                .desired
                                .has_lobby(now);
                        host = match book.address(
                            &settings.policy,
                            now,
                            member.player,
                            entrance,
                            lobby,
                        ) {
                            Ok(host) => host,
                            Err(error) => return Ok(Err(error)),
                        };
                        if let Entrance::Menu { group } = entrance {
                            let state = crate::repository::Snapshot::load(tx, *network)?;
                            if !crate::live::menu_entry_open(
                                tx,
                                &state.desired,
                                *group,
                                settings.policy.room(host),
                            )? {
                                return Ok(Err(SeatError::Ineligible));
                            }
                        }
                        // If reclaim expired or routing refused it, a player
                        // with no live attachment can still wait for a lobby.
                        // Enrollment alone never consumes a remaining grant.
                        if settings
                            .policy
                            .room(host)
                            .is_some_and(|room| book.returning(member.player, room.group))
                            && !ledger.claims(now).any(|(c, status)| {
                                c.member.player == member.player
                                    && status != atoll_routing::seats::Status::Grant
                            })
                        {
                            host = "";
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
                    let original = book.clone();
                    if book.connecting() {
                        book.reconcile(&super::load(tx, *network)?, now);
                    }
                    // A reconnect may no longer be allowed into its game.
                    // Only the verified replacement session may give up the
                    // old ticket when it explicitly asks for a lobby instead.
                    if let Some((member, Entrance::Address(address), _)) = arrival
                        && address.is_empty()
                    {
                        book.abandon_previous_menu(member);
                    }
                    let result = action(&settings.policy, &mut book, now, host);
                    if result.is_ok()
                        && let Some((member, _, facts)) = arrival
                    {
                        book.bind(member.player, party, facts);
                    }
                    book.commit(tx, *network, &original, settings.policy.lobby, now, None)?;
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
        self.enqueue_at(member, &Entrance::Address(host.into()), permissions, facts)
    }

    /// Join from a virtual host or a verified menu transfer. Both use the
    /// same epoch, policy, rank, roster and reconnect checks.
    pub fn enqueue_at(
        &self,
        member: Member,
        entrance: &Entrance,
        permissions: &[String],
        facts: Facts,
    ) -> ResultSeat<(Attachment, Position)> {
        self.queue_change(
            Some((member, entrance, facts)),
            |policy, book, now, host| {
                if matches!(entrance, Entrance::Menu { .. } | Entrance::Resume { .. })
                    && host.is_empty()
                {
                    return Err(SeatError::Ineligible);
                }
                let key = match entrance {
                    Entrance::Resume { ticket } => {
                        book.resume_menu(*ticket, member, policy, now)?
                    }
                    _ => book.join(policy, now, member, host, permissions)?,
                };
                if matches!(entrance, Entrance::Menu { .. }) {
                    book.mark_menu(key)?;
                }
                let position = book
                    .poll(policy, now, &[(key, false)])
                    .pop()
                    .ok_or(SeatError::Unavailable)??;
                Ok((key, position))
            },
        )
    }

    /// Verify the exact waiting attachment and source session without
    /// granting readiness, changing rank or extending the grace period.
    /// Absence or expiry returns false. A conflicting, live attachment fails.
    pub fn transferable_ticket(&self, key: Attachment, member: Member) -> ResultSeat<bool> {
        self.queue_change(None, |_, book, now, _| book.transferable(key, member, now))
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
        self.queue_change(None, |policy, book, now, _| {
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
        self.queue_change(None, |policy, book, now, _| {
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

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use atoll_routing::{
        Target,
        seats::{ReservationId, Role},
    };
    use atoll_store::{Store, insights::activity};
    use atoll_types::{GroupId, insights::Range, players::SessionEpoch};

    use super::*;
    use crate::queues::RoomPolicy;

    #[test]
    fn terminal_tickets_count_once_across_retries_reattachments_and_idle_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let group = GroupId::generate();
        let start = Timestamp::now();
        let at = |seconds| start.checked_add(Duration::from_secs(seconds)).unwrap();
        let authority = |seconds| {
            let mut handle = Authority::managed(store.clone(), network);
            let now = at(seconds);
            handle.clock = Arc::new(move || now);
            handle
        };
        let member = |id| Member {
            player: PlayerId(uuid::Uuid::from_u128(id)),
            epoch: SessionEpoch::generate(),
            reference: None,
        };
        let policy = QueuePolicy {
            rooms: vec![RoomPolicy {
                matchmaking: None,
                host: "arena.example".into(),
                group,
                minimum: 2,
                shorten_at: 4,
                capacity: 8,
                countdown_seconds: 30,
                short_seconds: 10,
            }],
            ..QueuePolicy::default()
        };
        let join = |seconds, player| {
            authority(seconds)
                .queue_change(None, |_, book, now, _| {
                    book.join(&policy, now, player, "arena.example", &[])
                })
                .unwrap()
        };
        let entrant = member(1);
        let stale = join(0, entrant);
        authority(1).leave_queue(stale, true).unwrap();
        join(2, entrant);
        authority(3).leave_queue(stale, false).unwrap();
        let claim = Claim {
            placement: None,
            reservation: ReservationId::generate(),
            target: Target {
                replica: "arena".into(),
                generation: 1,
            },
            member: entrant,
            role: Role::Participant,
            expires_at: at(20),
        };
        let allocate = || {
            authority(4)
                .write(|_, mut ctx, _| ctx.with_queues(|_, book| assert!(book.allocated(&claim))))
                .unwrap()
        };
        allocate();
        authority(4)
            .write(|_, mut ctx, _| ctx.queue_settled(&claim, false))
            .unwrap();
        allocate();
        let rejected = authority(4).write(|_, mut ctx, _| {
            ctx.queue_settled(&claim, true)?;
            Err::<(), _>(SeatError::Conflict)
        });
        assert_eq!(rejected, Err(SeatError::Conflict));
        assert_eq!(authority(4).inspect_queues().unwrap().connecting, 1);
        for _ in 0..2 {
            authority(5)
                .write(|_, mut ctx, _| ctx.queue_settled(&claim, true))
                .unwrap();
        }
        let cancelled = join(6, member(2));
        authority(7).leave_queue(cancelled, false).unwrap();
        authority(7).leave_queue(cancelled, false).unwrap();
        let expired = join(8, member(3));
        authority(9).leave_queue(expired, true).unwrap();
        let report = |scope, seconds| {
            store
                .read(|tx| activity(tx, network, scope, Range::Hours24, at(seconds)))
                .unwrap()
        };
        authority(38).refresh().unwrap();
        assert_eq!(report(None, 38).abandoned, 1);
        authority(39).refresh().unwrap();
        authority(40).refresh().unwrap();
        for scope in [None, Some(group)] {
            let current = report(scope, 40);
            assert_eq!(current.abandoned, 2);
            assert_eq!(current.queue.samples, 1);
            assert_eq!(current.queue.median_seconds, Some(5));
            assert_eq!(current.queue.p90_seconds, Some(5));
        }
        assert_eq!(report(Some(GroupId::generate()), 40).abandoned, 0);
    }
}
