use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};
use serde::{Deserialize, Serialize};

use super::{
    Claim, Inspection, Limits, Member, Pressure, ReservationId, Role, SeatError, SeatView, Status,
    pressure::Counts,
};
use crate::{CompiledPolicy, Purpose, Rejection, Replica, RouteRequest, Target};

/// Fresh inputs, obtained by control under the same writer as the ledger.
/// Every member has passed admission and any membership fence at this point.
pub struct Allocation<'a> {
    /// Concrete named roster. Never allocate from party size alone.
    pub members: &'a [Member],
    /// Verified routing facts.
    pub route: &'a RouteRequest,
    /// Published policy.
    pub policy: &'a CompiledPolicy,
    /// Current authoritative destination.
    pub replica: &'a Replica,
    /// Whether reported occupancy includes the attached edges.
    pub includes_local: bool,
    /// Global role and connection ceilings and deadlines.
    pub limits: Limits,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Seat {
    claim: Claim,
    issued: Timestamp,
    phase: Option<String>,
    release: Option<String>,
    policy: u64,
    purpose: Purpose,
    status: Status,
    epoch: SessionEpoch,
    grant_until: Option<Timestamp>,
    // Occupants already present before these named arrivals. In particular,
    // an unchanged 58/60 report must not erase the next two confirmations.
    baseline: Counts,
}

impl Seat {
    fn deadline(&self) -> Option<Timestamp> {
        match self.status {
            Status::Held | Status::Redeemed => Some(self.claim.expires_at),
            Status::Grant => self.grant_until,
            _ => None,
        }
    }

    fn active(&self, now: Timestamp) -> bool {
        self.deadline().is_none_or(|end| now < end)
    }

    fn matches(&self, replica: &Replica) -> bool {
        self.claim.target.generation == replica.generation
            && self.claim.target.replica == replica.replica
            && self.phase == replica.phase
            && self.release == replica.release
    }
}

/// Live charges only. Durable request receipts are stored separately so that
/// releasing a seat never forgets the corresponding idempotency key.
#[derive(Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    seats: Vec<Seat>,
    suspended: bool,
}

impl Ledger {
    /// Refuse new ownership and commitments while retaining established play.
    pub fn suspend(&mut self) {
        self.suspended = true;
    }

    /// Reject new commitments during a partition.
    pub fn available(&self) -> Result<(), SeatError> {
        if self.suspended {
            Err(SeatError::Unavailable)
        } else {
            Ok(())
        }
    }

    /// Remove expired holds and grants. An uncertain arrival requires explicit
    /// evidence of absence even after the original hold deadline.
    pub fn expire(&mut self, now: Timestamp) {
        self.seats.retain(|seat| seat.active(now));
    }

    /// Does this snapshot have any past-deadline rows to reap?
    pub fn has_expired(&self, now: Timestamp) -> bool {
        self.seats.iter().any(|s| !s.active(now))
    }

    /// Privacy discovery includes expired rows awaiting collection. This
    /// lookup never proves that the player holds a live seat.
    pub fn contains_player(&self, player: PlayerId) -> bool {
        self.seats.iter().any(|s| s.claim.member.player == player)
    }

    /// A confirmed replacement fences every claim on the previous lifetime.
    pub fn fence(&mut self, replica: &Replica) {
        self.seats.retain(|s| {
            s.claim.target.replica != replica.replica
                || s.claim.target.generation >= replica.generation
        });
    }

    /// Apply confirmed generation replacements in a single pass over live charges.
    pub fn fence_directory(&mut self, replicas: &BTreeMap<String, Replica>) {
        self.seats.retain(|seat| {
            let target = &seat.claim.target;
            replicas
                .get(&target.replica)
                .is_none_or(|r| r.generation <= target.generation)
        });
    }

    /// A returning edge must prove the exact set of surviving attachments.
    /// Counts or an incomplete inventory cannot reopen the authority.
    pub fn resume(&mut self, confirmed: &[Claim], now: Timestamp) -> Result<(), SeatError> {
        self.expire(now);
        if self
            .seats
            .iter()
            .any(|s| matches!(s.status, Status::Uncertain | Status::Redeemed))
        {
            return Err(SeatError::Uncertain);
        }
        let occupied = self.seats.iter().filter(|s| s.status == Status::Occupied);
        if occupied.clone().count() != confirmed.len()
            || !occupied.into_iter().all(|s| confirmed.contains(&s.claim))
        {
            return Err(SeatError::Stale);
        }
        self.suspended = false;
        Ok(())
    }

    /// Build a pressure overlay. Excluding a player's own grant or in-flight
    /// claim avoids double charging when rechecking its admission.
    pub fn pressure(&self, except: &[PlayerId], now: Timestamp) -> Pressure {
        let mut pressure = Pressure::default();
        for seat in &self.seats {
            if seat.active(now) {
                pressure.charge(
                    &seat.claim.target,
                    seat.claim.role,
                    seat.status,
                    seat.baseline,
                    except.contains(&seat.claim.member.player),
                );
            }
        }
        pressure
    }

    /// Hint for an authenticated return. No privilege is conferred by this lookup.
    pub fn grant(&self, player: PlayerId, now: Timestamp) -> Option<Target> {
        self.seats
            .iter()
            .find(|s| s.status == Status::Grant && s.claim.member.player == player && s.active(now))
            .map(|s| s.claim.target.clone())
    }

    fn validate_members(&self, plan: &Allocation<'_>) -> Result<Vec<PlayerId>, SeatError> {
        let mut roster = Vec::with_capacity(plan.members.len());
        if plan.members.is_empty()
            || plan.members.len() > 16
            || plan.route.party_size as usize != plan.members.len()
        {
            return Err(SeatError::Party);
        }
        for member in plan.members {
            if roster.contains(&member.player) {
                return Err(SeatError::Party);
            }
            roster.push(member.player);
            for s in self
                .seats
                .iter()
                .filter(|s| s.claim.member.player == member.player)
            {
                match s.status {
                    Status::Uncertain => return Err(SeatError::Uncertain),
                    Status::Occupied
                        if s.epoch != member.epoch
                            || member.reference != s.claim.member.reference =>
                    {
                        return Err(SeatError::Stale);
                    }
                    Status::Occupied
                        if s.claim.target != plan.replica.target()
                            && !matches!(
                                plan.route.purpose,
                                Purpose::Join | Purpose::Reconnect
                            ) => {}
                    Status::Grant => {
                        if s.epoch == member.epoch || member.reference != s.claim.member.reference {
                            return Err(SeatError::Stale);
                        }
                        if s.claim.target == plan.replica.target()
                            && plan.route.purpose == Purpose::Reconnect
                            && (!s.matches(plan.replica) || s.claim.role != plan.route.role())
                        {
                            return Err(SeatError::Stale);
                        }
                    }
                    _ => return Err(SeatError::Conflict),
                }
            }
        }
        Ok(roster)
    }

    fn global_fits<'a>(
        &self,
        plan: &Allocation<'_>,
        roster: &[PlayerId],
        pressure: &Pressure,
        directory: impl Iterator<Item = (&'a Replica, bool)>,
    ) -> bool {
        // A switch keeps its old destination usable but is a single connection
        // globally. A role change must fit both roles until cutover.
        let mut connections = BTreeSet::new();
        let mut participants = BTreeSet::new();
        let mut spectators = BTreeSet::new();
        let mut charge = |player, role| {
            connections.insert(player);
            match role {
                Role::Participant => participants.insert(player),
                Role::Spectator => spectators.insert(player),
            };
        };
        for s in &self.seats {
            if s.status != Status::Grant || !roster.contains(&s.claim.member.player) {
                charge(s.claim.member.player, s.claim.role);
            }
        }
        for &player in roster {
            charge(player, plan.route.role());
        }
        let mut used = Counts {
            total: connections.len() as u32,
            participants: participants.len() as u32,
            spectators: spectators.len() as u32,
        };
        for (replica, inclusive) in directory {
            let extra = pressure.external(replica, inclusive);
            used.total = used.total.saturating_add(extra.total);
            used.participants = used.participants.saturating_add(extra.participants);
            used.spectators = used.spectators.saturating_add(extra.spectators);
        }
        used.total <= plan.limits.connections
            && used.participants <= plan.limits.participants
            && used.spectators <= plan.limits.spectators
    }

    /// Charge the entire roster or none. The iterator covers the authoritative
    /// directory and whether each report includes the authority's own sessions.
    pub fn allocate<'a>(
        &mut self,
        plan: Allocation<'_>,
        directory: impl Iterator<Item = (&'a Replica, bool)>,
        now: Timestamp,
    ) -> Result<Vec<Claim>, SeatError> {
        self.available()?;
        self.expire(now);
        let roster = self.validate_members(&plan)?;
        let pressure = self.pressure(&roster, now);
        let mut candidate = plan.replica.clone();
        pressure.apply(&mut candidate, plan.includes_local);
        let seconds =
            u64::try_from(now.into_jiff().as_second()).map_err(|_| SeatError::Unavailable)?;
        let decision = plan
            .policy
            .evaluate(plan.route, std::slice::from_ref(&candidate), seconds);
        if decision.selected.is_none() {
            return Err(
                if decision
                    .rejected
                    .first()
                    .is_some_and(|r| r.reason == Rejection::Full)
                {
                    SeatError::Full
                } else {
                    SeatError::Ineligible
                },
            );
        }
        if !self.global_fits(&plan, &roster, &pressure, directory) {
            return Err(SeatError::GlobalFull);
        }
        let expires_at = now
            .checked_add(Duration::from_secs(plan.limits.hold_seconds.into()))
            .filter(|&end| end > now)
            .ok_or(SeatError::Expired)?;
        let reservation = ReservationId::generate();
        let baseline = pressure.initial(plan.replica, plan.includes_local);
        // An exact reconnect must return to the same arena world, never
        // to staging or a different round on the same backend.
        let mut returning = BTreeMap::new();
        self.seats.retain(|seat| {
            let remove = seat.status == Status::Grant && roster.contains(&seat.claim.member.player);
            if remove
                && plan.route.purpose == Purpose::Reconnect
                && seat.claim.target == candidate.target()
                && let Some(placement) = seat.claim.placement
            {
                returning.insert(seat.claim.member.player, placement);
            }
            !remove
        });
        Ok(plan
            .members
            .iter()
            .map(|&member| {
                let claim = Claim {
                    placement: returning.remove(&member.player),
                    reservation,
                    target: candidate.target(),
                    member,
                    expires_at,
                    role: plan.route.role(),
                };
                self.seats.push(Seat {
                    claim: claim.clone(),
                    issued: now,
                    phase: candidate.phase.clone(),
                    release: candidate.release.clone(),
                    policy: plan.policy.revision(),
                    purpose: plan.route.purpose,
                    status: Status::Held,
                    epoch: member.epoch,
                    grant_until: None,
                    baseline,
                });
                claim
            })
            .collect())
    }

    /// Bind an entire newly held roster to one lease, before giving any
    /// claim to a proxy. The authority must commit or discard this transaction.
    pub fn bind_match(
        &mut self,
        claims: &mut [Claim],
        placements: &BTreeMap<PlayerId, super::MatchPlacement>,
    ) -> Result<(), SeatError> {
        let first = claims.first().ok_or(SeatError::Party)?;
        let slot = placements
            .get(&first.member.player)
            .ok_or(SeatError::Party)?;
        let held = self
            .seats
            .iter()
            .filter(|s| s.claim.reservation == first.reservation);
        if placements.len() != claims.len()
            || held.clone().count() != claims.len()
            || held.clone().any(|s| {
                s.status != Status::Held
                    || s.claim.placement.is_some()
                    || !claims.contains(&s.claim)
                    || placements.get(&s.claim.member.player).is_none_or(|value| {
                        value.team == 0
                            || value.slot == Some(0)
                            || *value
                                != super::MatchPlacement {
                                    team: value.team,
                                    ..*slot
                                }
                    })
            })
        {
            return Err(SeatError::Party);
        }
        let reservation = first.reservation;
        for claim in claims {
            claim.placement = placements.get(&claim.member.player).copied();
        }
        for seat in self
            .seats
            .iter_mut()
            .filter(|s| s.claim.reservation == reservation)
        {
            seat.claim.placement = placements.get(&seat.claim.member.player).copied();
        }
        Ok(())
    }

    fn seat_mut(&mut self, claim: &Claim, now: Timestamp) -> Result<&mut Seat, SeatError> {
        let seat = self.seats.iter_mut().find(|s| s.claim == *claim).ok_or(
            if now >= claim.expires_at {
                SeatError::Expired
            } else {
                SeatError::Stale
            },
        )?;
        if !seat.active(now) {
            return Err(SeatError::Expired);
        }
        Ok(seat)
    }

    /// Original admission action and current owner, including a rotated
    /// session epoch after a confirmed transfer.
    pub fn binding(
        &self,
        claim: &Claim,
        now: Timestamp,
    ) -> Result<(Purpose, SessionEpoch), SeatError> {
        self.seats
            .iter()
            .find(|s| s.claim == *claim && s.active(now))
            .map(|s| (s.purpose, s.epoch))
            .ok_or(if now >= claim.expires_at {
                SeatError::Expired
            } else {
                SeatError::Stale
            })
    }

    /// Recheck the lifetime and policy fence against an authenticated report.
    /// A heartbeat may already include this player at the arrival barrier.
    pub fn validate(
        &self,
        claim: &Claim,
        replica: &Replica,
        revision: u64,
        now: Timestamp,
    ) -> Result<(), SeatError> {
        let Some(seat) = self.seats.iter().find(|s| s.claim == *claim) else {
            return Err(if now >= claim.expires_at {
                SeatError::Expired
            } else {
                SeatError::Stale
            });
        };
        if !seat.matches(replica) || revision != seat.policy {
            return Err(SeatError::Stale);
        }
        let seconds =
            u64::try_from(now.into_jiff().as_second()).map_err(|_| SeatError::Unavailable)?;
        if !replica.ready
            || !replica.online
            || replica.blocked
            || replica.failed
            || replica.draining
            || replica.weight == 0
            || replica.lease_until.is_some_and(|end| end <= seconds)
        {
            return Err(SeatError::Ineligible);
        }
        Ok(())
    }

    /// Mark forwarding in progress. Duplicate runtime presentation cannot
    /// open a second connection.
    pub fn redeem(&mut self, claim: &Claim, now: Timestamp) -> Result<(), SeatError> {
        self.available()?;
        let seat = self.seat_mut(claim, now)?;
        if seat.status != Status::Held {
            return Err(SeatError::Replay);
        }
        seat.status = Status::Redeemed;
        Ok(())
    }

    /// Record a proven arrival once, fencing the pre-transfer epoch.
    pub fn confirm(
        &mut self,
        claim: &Claim,
        epoch: SessionEpoch,
        now: Timestamp,
    ) -> Result<(), SeatError> {
        self.available()?;
        self.commit_arrival(claim, epoch, now)
    }

    fn commit_arrival(
        &mut self,
        claim: &Claim,
        epoch: SessionEpoch,
        now: Timestamp,
    ) -> Result<(), SeatError> {
        let seat = self.seat_mut(claim, now)?;
        match seat.status {
            Status::Occupied if seat.epoch == epoch => return Ok(()),
            Status::Redeemed | Status::Uncertain if now < claim.expires_at => {}
            Status::Uncertain => return Err(SeatError::Expired),
            _ => return Err(SeatError::Stale),
        }
        seat.status = Status::Occupied;
        seat.epoch = epoch;
        self.seats
            .retain(|s| s.claim.member.player != claim.member.player || s.claim == *claim);
        Ok(())
    }

    /// Prevent a second placement after loss of an arrival acknowledgement.
    pub fn uncertain(&mut self, claim: &Claim, now: Timestamp) -> Result<(), SeatError> {
        let seat = self.seat_mut(claim, now)?;
        match seat.status {
            Status::Redeemed => seat.status = Status::Uncertain,
            Status::Occupied | Status::Uncertain => {}
            _ => return Err(SeatError::Stale),
        }
        Ok(())
    }

    /// Resolve by exact claim. An already committed arrival wins over a lost
    /// acknowledgement. A subsequent departure must be explicit.
    pub fn reconcile(
        &mut self,
        claim: &Claim,
        arrived: Option<SessionEpoch>,
        now: Timestamp,
    ) -> Result<Status, SeatError> {
        if let Some(epoch) = arrived {
            self.commit_arrival(claim, epoch, now)?;
        } else if matches!(
            self.status(claim, now),
            Status::Uncertain | Status::Redeemed | Status::Held
        ) {
            self.seats.retain(|s| s.claim != *claim);
        }
        Ok(self.status(claim, now))
    }

    /// Inspect a named claim. Counts cannot answer this question.
    pub fn status(&self, claim: &Claim, now: Timestamp) -> Status {
        self.seats
            .iter()
            .find(|s| s.claim == *claim && s.active(now))
            .map_or(Status::Released, |s| s.status)
    }

    /// Release a known failure or confirmed departure. Late releases from a
    /// superseded socket cannot touch its replacement.
    pub fn release(&mut self, claim: &Claim, now: Timestamp) -> Result<(), SeatError> {
        if self.status(claim, now) == Status::Uncertain {
            return Err(SeatError::Uncertain);
        }
        self.seats.retain(|s| s.claim != *claim);
        Ok(())
    }

    /// Preserve a confirmed seat for a bounded reconnect. Duplicate loss
    /// notifications never extend the original window.
    pub fn edge_lost(
        &mut self,
        claim: &Claim,
        limits: Limits,
        now: Timestamp,
    ) -> Result<(), SeatError> {
        match self.status(claim, now) {
            Status::Occupied if limits.reconnect_seconds > 0 => {
                let seat = self.seat_mut(claim, now)?;
                let end = now
                    .checked_add(Duration::from_secs(limits.reconnect_seconds.into()))
                    .ok_or(SeatError::Expired)?;
                seat.status = Status::Grant;
                seat.issued = now;
                seat.grant_until = Some(end);
                Ok(())
            }
            Status::Grant => Ok(()),
            _ => self.release(claim, now),
        }
    }

    /// Read all live claims for a trusted local recovery inventory.
    pub fn claims(&self, now: Timestamp) -> impl Iterator<Item = (&Claim, Status)> {
        self.seats
            .iter()
            .filter(move |s| s.active(now))
            .map(|s| (&s.claim, s.status))
    }

    pub(super) fn levels(&self, now: Timestamp) -> (u32, f64) {
        let mut held = 0;
        let mut age = 0.0_f64;
        for s in &self.seats {
            if s.status != Status::Occupied && s.active(now) {
                held += 1;
                age = age.max(
                    now.duration_since(s.issued)
                        .unwrap_or_default()
                        .as_secs_f64(),
                );
            }
        }
        (held, age)
    }

    /// Redacted, logical snapshot without advancing any deadlines.
    pub fn inspect(&self, now: Timestamp) -> Inspection {
        let mut view = Inspection {
            suspended: self.suspended,
            ..Inspection::default()
        };
        for s in self.seats.iter().filter(|s| s.active(now)) {
            if s.status == Status::Occupied {
                view.occupied += 1;
            } else {
                view.held += 1;
            }
            if s.status == Status::Grant {
                view.grants += 1;
            }
            view.reservations.push(SeatView {
                reservation: s.claim.reservation,
                target: s.claim.target.clone(),
                phase: s.phase.clone(),
                role: s.claim.role,
                status: s.status,
                age_seconds: now.duration_since(s.issued).unwrap_or_default().as_secs(),
                expires_at: s.deadline(),
            });
        }
        view
    }
}
