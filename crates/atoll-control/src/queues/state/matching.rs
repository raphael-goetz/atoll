//! One managed network writer owns the queue, roster, seat ledger and command
//! sequence. Runtime reports are evidence only for their exact generation.

mod allocation;
mod privacy;
mod roster;

use std::collections::{BTreeMap, BTreeSet};

use atoll_routing::{
    CompiledPolicy, Replica,
    matchmaking::{Deferred, Rules},
    seats::{Claim, Ledger, Member, PartyRevision, RequestId, ReservationId, Status},
};
use atoll_store::{BlobId, Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{ApiError, GroupId, InstanceId, NetworkId, PlayerId, Timestamp};
use serde::{Deserialize, Serialize};

use super::{Book, Ticket, after};
use crate::{
    ArenaAction, Boundary, GetRoutingPolicy, Instance, ListInstances, Query, admission,
    queues::{self, MatchFailure, MatchPhase, MatchView, RoomPolicy},
    repository::Snapshot,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Offer {
    pub(super) request: RequestId,
    pub(super) claim: Claim,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Participant {
    ticket: ReservationId,
    member: Member,
    party: Option<PartyRevision>,
    team: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    menu: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Lease {
    pub(super) view: MatchView,
    revision: u64,
    map: String,
    existing_slots: BTreeSet<u32>,
    sequence: Option<u64>,
    roster: Vec<Participant>,
    /// Game build the template pins, until the arena acknowledged running it
    /// in the created match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game: Option<BlobId>,
    /// Sequence of the game assignment command once submitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_sequence: Option<u64>,
    #[serde(default)]
    finished: bool,
}

impl Lease {
    fn plays_round(&self, instance: InstanceId, generation: u64, slot: u32) -> bool {
        self.view.instance == instance
            && self.view.generation == generation
            && self.view.slot == Some(slot)
            && self.game_sequence.is_some()
            && matches!(self.view.phase, MatchPhase::Starting | MatchPhase::Running)
    }

    // Both a positive Start acknowledgement and the round's final result
    // prove the handoff succeeded. Only consume this roster's own tickets.
    fn consume_tickets(&self, entries: &mut BTreeMap<PlayerId, Ticket>) {
        for participant in &self.roster {
            let player = participant.member.player;
            if entries
                .get(&player)
                .is_some_and(|t| t.id == participant.ticket)
            {
                entries.remove(&player);
            }
        }
    }

    fn arena(&self) -> bool {
        self.sequence.is_some()
    }

    fn charges(&self, ledger: &Ledger, now: Timestamp) -> Vec<(Claim, Status)> {
        ledger
            .claims(now)
            .filter(|(claim, _)| claim.placement.is_some_and(|p| p.lease == self.view.id))
            .map(|(claim, state)| (claim.clone(), state))
            .collect()
    }
}

impl Book {
    fn has_menu_ticket(&self, roster: &[Participant]) -> bool {
        roster.iter().any(|p| {
            self.entries
                .get(&p.member.player)
                .is_some_and(|ticket| ticket.id == p.ticket && ticket.menu)
        })
    }

    pub(super) fn preparing_tickets(&self) -> impl Iterator<Item = ReservationId> + '_ {
        self.leases
            .values()
            .filter(|lease| lease.view.phase == MatchPhase::Preparing)
            .flat_map(|lease| lease.roster.iter().map(|p| p.ticket))
    }

    pub(crate) fn returning(&self, player: atoll_types::PlayerId, group: GroupId) -> bool {
        self.leases.values().any(|lease| {
            lease.view.phase == MatchPhase::Running
                && lease.view.group == group
                && lease.roster.iter().any(|p| p.member.player == player)
        })
    }

    pub(super) fn started(&self, ticket: ReservationId) -> bool {
        self.leases.values().any(|lease| {
            (lease.view.phase == MatchPhase::Running || lease.finished)
                && lease.roster.iter().any(|p| p.ticket == ticket)
        })
    }

    // Only a live lease can supply a missing roster after an upgrade.
    pub(crate) fn awaiting_start_record(
        &self,
        instance: InstanceId,
        generation: u64,
        slot: u32,
        now: Timestamp,
    ) -> bool {
        self.leases.values().any(|lease| {
            !lease.finished
                && lease.view.deadline > now
                && lease.plays_round(instance, generation, slot)
        })
    }

    // A queued game plays one round. The result can arrive before the first
    // heartbeat acknowledging Start, or after the slot was already retired.
    pub(crate) fn finish_game(
        &mut self,
        tx: &WriteTx,
        network: NetworkId,
        row: &crate::StoredResult,
    ) -> atoll_store::Result<bool> {
        let Some(lease) = self
            .leases
            .values_mut()
            .find(|lease| lease.plays_round(row.instance_id, row.generation, row.record.match_id))
        else {
            return Ok(false);
        };
        if lease.view.phase == MatchPhase::Starting {
            lease.consume_tickets(&mut self.entries);
            self.failures.remove(&lease.view.group);
        }
        lease.finished = true;
        lease.view.phase = MatchPhase::Closing;
        // A guest can finish before the draw if it lost its minimum roster.
        // A committed draw, a scored game and an operator abort are all final.
        let record = &row.record;
        if record.outcome != crate::RoundEnd::Finished
            || record.result_at.is_some()
            || record.winner.is_some()
            || !record.summary.is_empty()
            || !record.placements.is_empty()
            || !record.stats.is_empty()
        {
            return Ok(true);
        }
        let policy = queues::settings(tx, network)?.policy;
        let Some(room) = policy
            .rooms
            .iter()
            .find(|room| room.group == lease.view.group)
        else {
            return Ok(true);
        };
        let now = Timestamp::now();
        let ledger = admission::load(tx, network)?;
        let present: Vec<_> = lease
            .charges(&ledger, now)
            .into_iter()
            .filter(|(_, status)| *status == Status::Occupied)
            .filter_map(|(claim, _)| {
                let player = lease
                    .roster
                    .iter()
                    .find(|p| p.member.player == claim.member.player)?;
                Some((claim.member, player.menu))
            })
            .collect();
        if present.len() < room.minimum as usize {
            for (member, menu) in present {
                // Reserve a new wait, never a seat. Fallback must reattach
                // under the proxy's current epoch, party and admission checks.
                // A full queue or a newer ticket takes precedence.
                if !self.entries.contains_key(&member.player)
                    && let Ok(key) = self.join(&policy, now, member, &room.host, &[])
                    && let Some(ticket) = self.entries.get_mut(&key.player)
                {
                    ticket.menu = menu;
                    ticket.live_until = now;
                    ticket.expires = after(now, policy.grace_seconds);
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn matched(&self, player: atoll_types::PlayerId) -> bool {
        self.leases.values().any(|lease| {
            matches!(
                lease.view.phase,
                MatchPhase::Transferring | MatchPhase::Starting | MatchPhase::Running
            ) && lease.roster.iter().any(|p| p.member.player == player)
        })
    }

    fn intact(
        &self,
        tx: &WriteTx,
        network: NetworkId,
        now: Timestamp,
        lease: &Lease,
        charges: &[(Claim, Status)],
    ) -> bool {
        if charges.len() != lease.roster.len() {
            return false;
        }
        let mut checked = BTreeSet::new();
        for player in &lease.roster {
            if player.party.is_none()
                && !player.member.reference.is_some_and(|reference| {
                    matches!(atoll_social::remains_solo(tx, network, reference), Ok(true))
                })
            {
                return false;
            }
            if let Some(party) = player.party
                && checked.insert(party.party)
                && atoll_social::reservation_roster(tx, network, party.party, party.revision, now)
                    .is_err()
            {
                return false;
            }
            // Everybody had arrived when the round began to start. Whoever lost the
            // connection since keeps the seat for a while and may be on the way back.
            if lease.view.phase == MatchPhase::Starting {
                if charges
                    .iter()
                    .any(|(claim, _)| claim.member.player == player.member.player)
                {
                    continue;
                }
                return false;
            }
            let Some((claim, status)) = charges
                .iter()
                .find(|(claim, _)| claim.member == player.member)
            else {
                return false;
            };
            // An arrival may already have rotated its epoch at the barrier.
            if *status == Status::Occupied {
                continue;
            }
            if !matches!(status, Status::Held | Status::Redeemed | Status::Uncertain)
                || !self
                    .entries
                    .get(&player.member.player)
                    .is_some_and(|ticket| {
                        ticket.id == player.ticket
                            && ticket.ready
                            && ticket.live_until > now
                            && ticket.epoch == player.member.epoch
                            && ticket.connecting == Some(claim.reservation)
                            && ticket
                                .offer
                                .as_ref()
                                .is_some_and(|offer| &offer.claim == claim)
                    })
            {
                return false;
            }
        }
        true
    }

    /// Record why the group's matches run no game. A retry that fails for
    /// the same reason keeps the first record and writes nothing.
    fn fail(&mut self, group: GroupId, reason: String, since: Timestamp) {
        if self.failures.get(&group).is_none_or(|f| f.reason != reason) {
            self.failures.insert(group, MatchFailure { reason, since });
        }
    }

    /// Check sibling holds even between coordinator pulses. A cancellation
    /// invalidates every unconfirmed handoff immediately.
    pub(crate) fn valid_match(
        &self,
        tx: &WriteTx,
        network: NetworkId,
        ledger: &Ledger,
        claim: &Claim,
        now: Timestamp,
    ) -> bool {
        let Some(placement) = claim.placement else {
            return false;
        };
        let Some(lease) = self.leases.get(&placement.lease) else {
            return false;
        };
        !lease.finished
            && lease.view.deadline > now
            && lease.view.instance.to_string() == claim.target.replica
            && lease.view.generation == claim.target.generation
            && lease.view.slot == placement.slot
            && match lease.view.phase {
                MatchPhase::Transferring => {
                    // A withdrawal may race a seat offer between two pulses.
                    // Recheck the concrete release before redeeming that offer.
                    if self.has_menu_ticket(&lease.roster)
                        && !Snapshot::load(tx, network)
                            .and_then(|state| {
                                crate::live::menu_game_open(
                                    tx,
                                    &state.desired,
                                    lease.view.group,
                                    Some(lease.revision),
                                )
                            })
                            .unwrap_or(false)
                    {
                        return false;
                    }
                    self.intact(tx, network, now, lease, &lease.charges(ledger, now))
                }
                MatchPhase::Starting | MatchPhase::Running => lease
                    .roster
                    .iter()
                    .any(|p| p.member.player == claim.member.player && p.team == placement.team),
                _ => false,
            }
    }
}

struct Round<'a> {
    network: NetworkId,
    desired: &'a crate::Desired,
    lobby: Option<GroupId>,
    now: Timestamp,
    instances: &'a [Instance],
    replicas: &'a [Replica],
    policy: &'a CompiledPolicy,
    room: &'a RoomPolicy,
    rules: &'a Rules,
    grace: u32,
}

impl Round<'_> {
    fn instance(&self, lease: &Lease) -> Option<&Instance> {
        self.instances.iter().find(|i| {
            i.assignment.id == lease.view.instance
                && i.assignment.generation == lease.view.generation
        })
    }

    fn abort(&self, book: &mut Book, ledger: &mut Ledger, lease: &mut Lease) {
        for (claim, state) in lease.charges(ledger, self.now) {
            // An uncertain arrival must still be reconciled by its socket owner.
            if matches!(state, Status::Held | Status::Redeemed)
                && ledger.release(&claim, self.now).is_ok()
            {
                book.settled(&claim, false);
            }
        }
        // A match that closes gave its tickets back before. They may have the next match.
        let waiting: &[_] = if lease.view.phase == MatchPhase::Closing {
            &[]
        } else {
            &lease.roster
        };
        for p in waiting {
            if let Some(ticket) = book
                .entries
                .get_mut(&p.member.player)
                .filter(|t| t.id == p.ticket)
            {
                ticket.offer = None;
                ticket.reason = Some(Deferred::Preparation);
                // A game refusal ends only this roster's menu visits. A
                // missing participant or a lost slot is still retryable.
                if ticket.menu && lease.view.reason.is_some() {
                    ticket.game_refused = true;
                    ticket.ready = false;
                }
                if !ticket.ready && ticket.live_until <= self.now {
                    ticket.expires = after(self.now, self.grace);
                }
            }
        }
        if lease.view.phase == MatchPhase::Preparing {
            book.rooms.remove(&lease.view.group);
        }
        lease.view.phase = MatchPhase::Closing;
    }

    /// Keep the reason on the match and, past its end, on the group.
    fn unplayable(&self, book: &mut Book, lease: &mut Lease, reason: String) {
        book.fail(lease.view.group, reason.clone(), self.now);
        lease.view.reason = Some(reason);
    }

    /// Return true while this lease still owns a slot or owes cleanup.
    fn progress(
        &self,
        tx: &mut WriteTx,
        book: &mut Book,
        ledger: &mut Ledger,
        lease: &mut Lease,
    ) -> Result<bool, ApiError> {
        // Older coordinators kept an early result in Starting until a
        // heartbeat arrived. The score already settled its tickets.
        if lease.finished && lease.view.phase == MatchPhase::Starting {
            lease.consume_tickets(&mut book.entries);
            lease.view.phase = MatchPhase::Closing;
        }
        let Some(instance) = self.instance(lease) else {
            self.abort(book, ledger, lease);
            return Ok(false);
        };
        if instance.phase.terminal() || instance.assignment.revision != lease.revision {
            self.abort(book, ledger, lease);
            return Ok(false);
        }
        let arena = instance
            .serving_runtime(self.now)
            .and_then(|r| r.arena.as_ref());
        let ack = arena
            .and_then(|r| r.last_command)
            .filter(|ack| Some(ack.sequence) == lease.sequence);
        if lease.view.phase == MatchPhase::Starting
            && let Some(slot) = lease.view.slot
            && ack.is_some_and(|ack| ack.match_id != Some(slot))
        {
            crate::results::starts::retire_queue(
                tx,
                (
                    self.network,
                    lease.view.instance,
                    lease.view.generation,
                    slot,
                ),
            )?;
        }
        if lease.arena()
            && lease.view.slot.is_none()
            && let Some(ack) = ack
        {
            // The acknowledgement must name a newly created slot. A stale
            // ID cannot transfer ownership or authorize closing another match.
            let Some(slot) = ack.match_id.filter(|id| !lease.existing_slots.contains(id)) else {
                self.abort(book, ledger, lease);
                return Ok(false);
            };
            lease.view.slot = Some(slot);
        }
        let current = arena.and_then(|a| a.matches.iter().find(|m| Some(m.id) == lease.view.slot));
        if matches!(
            lease.view.phase,
            MatchPhase::Preparing | MatchPhase::Transferring
        ) && book.has_menu_ticket(&lease.roster)
            && !crate::live::menu_game_open(
                tx,
                self.desired,
                self.room.group,
                Some(lease.revision),
            )?
        {
            self.unplayable(book, lease, "Kraken withdrew this game's release".into());
            self.abort(book, ledger, lease);
        }
        let expired = self.now >= lease.view.deadline;
        if expired
            && lease.view.phase == MatchPhase::Preparing
            && lease.game_sequence.is_some()
            && let Some(build) = lease.game
        {
            self.unplayable(
                book,
                lease,
                format!("The arena did not run game build {build} in time"),
            );
        }
        if lease.view.phase != MatchPhase::Closing
            && (expired
                || (lease.view.phase == MatchPhase::Preparing && !self.valid(tx, book, lease))
                || (arena.is_some()
                    && lease.view.slot.is_some()
                    && current.is_none_or(|m| {
                        m.resets != 0 || m.revision != lease.revision || m.map != lease.map
                    })))
        {
            self.abort(book, ledger, lease);
        }
        // Run the template's game in the created match before seating anyone.
        // A refused assignment (unknown build, no game host) closes the
        // match. Address arrivals keep their place for another attempt.
        // Without an answer the lease ends at its preparation deadline.
        if lease.view.phase == MatchPhase::Preparing
            && let (Some(build), Some(match_id)) = (lease.game, lease.view.slot)
        {
            if lease.game_sequence.is_none() {
                let action = if instance.group_kind == Some(crate::GroupKind::Dev) {
                    ArenaAction::DefaultGame { match_id }
                } else {
                    ArenaAction::Game { match_id, build }
                };
                if current.is_some_and(|m| m.state == "ready")
                    && let Some(seq) = self.submit(tx, instance, action)?
                {
                    lease.sequence = Some(seq);
                    lease.game_sequence = Some(seq);
                }
                return Ok(true);
            }
            match ack {
                Some(ack) if ack.match_id == Some(match_id) => {
                    lease.game = None;
                }
                Some(_) => {
                    let reason = format!("The arena refused to run game build {build}");
                    self.unplayable(book, lease, reason);
                    self.abort(book, ledger, lease);
                }
                None => return Ok(true),
            }
        }
        let previous = lease.view.phase;
        match lease.view.phase {
            MatchPhase::Preparing => {
                if !self.accepting(instance)
                    || lease.arena() && current.is_none_or(|m| m.state != "ready" || m.players != 0)
                {
                    return Ok(true);
                }
                if self.seats(tx, book, ledger, lease)? {
                    book.rooms.remove(&self.room.group);
                    return Ok(true);
                }
                self.abort(book, ledger, lease);
            }
            MatchPhase::Transferring => {
                let charges = lease.charges(ledger, self.now);
                if !book.intact(tx, self.network, self.now, lease, &charges) {
                    self.abort(book, ledger, lease);
                } else if charges.iter().all(|(_, state)| *state == Status::Occupied) {
                    if let Some(match_id) = lease.view.slot {
                        if let Some(seq) =
                            self.submit(tx, instance, ArenaAction::Start { match_id })?
                        {
                            if lease.game_sequence.is_some() {
                                let snapshot = Snapshot::load(tx, self.network)?;
                                crate::results::starts::queue(
                                    tx,
                                    &snapshot.desired,
                                    &instance.assignment,
                                    match_id,
                                    self.now,
                                    lease.roster.iter().map(|p| p.member.player),
                                )?;
                            }
                            lease.sequence = Some(seq);
                            lease.view.phase = MatchPhase::Starting;
                            lease.view.deadline = after(self.now, self.rules.prepare_seconds);
                        }
                    } else {
                        lease.view.phase = MatchPhase::Running;
                        lease.view.deadline = after(self.now, self.rules.round_seconds);
                    }
                }
            }
            MatchPhase::Starting => {
                let charges = lease.charges(ledger, self.now);
                if !book.intact(tx, self.network, self.now, lease, &charges) {
                    self.abort(book, ledger, lease);
                } else if let Some(ack) = ack {
                    if ack.match_id == lease.view.slot
                        && current.is_some_and(|m| m.state == "running")
                    {
                        // Only now the arena has shown that it can play the game.
                        book.failures.remove(&lease.view.group);
                        lease.view.phase = MatchPhase::Running;
                        lease.view.deadline = after(self.now, self.rules.round_seconds);
                    } else {
                        let reason = "The arena refused to start the round".to_owned();
                        self.unplayable(book, lease, reason);
                        self.abort(book, ledger, lease);
                    }
                }
            }
            // A version without start records began this round. Its result needs one.
            MatchPhase::Running => {
                if !lease.finished
                    && lease.game_sequence.is_some()
                    && let Some(slot) = lease.view.slot
                    && !crate::results::starts::known(
                        tx,
                        (
                            self.network,
                            lease.view.instance,
                            lease.view.generation,
                            slot,
                        ),
                    )?
                {
                    let snapshot = Snapshot::load(tx, self.network)?;
                    crate::results::starts::queue(
                        tx,
                        &snapshot.desired,
                        &instance.assignment,
                        slot,
                        self.now,
                        lease.roster.iter().map(|p| p.member.player),
                    )?;
                }
            }
            MatchPhase::Closing => {}
        }
        if previous != MatchPhase::Running && lease.view.phase == MatchPhase::Running {
            lease.consume_tickets(&mut book.entries);
        }
        if lease.view.phase == MatchPhase::Running
            && (lease.finished || lease.charges(ledger, self.now).is_empty())
        {
            lease.view.phase = MatchPhase::Closing;
        }
        if lease.view.phase == MatchPhase::Closing {
            if !lease.arena() {
                return Ok(false);
            }
            let Some(match_id) = lease.view.slot else {
                return Ok(true);
            };
            if arena.is_some() && current.is_none() {
                // The runtime has retired this exact slot. Late disconnects
                // are harmless because release compares the entire claim.
                for (claim, status) in lease.charges(ledger, self.now) {
                    if status != Status::Uncertain {
                        ledger
                            .release(&claim, self.now)
                            .map_err(|_| crate::conflict("Cannot release the closed match"))?;
                        book.settled(&claim, false);
                    }
                }
                return Ok(false);
            }
            if let Some(sequence) = self.submit(tx, instance, ArenaAction::Close { match_id })? {
                lease.sequence = Some(sequence);
            }
        }
        Ok(true)
    }

    fn tick(&self, tx: &mut WriteTx, book: &mut Book, ledger: &mut Ledger) -> Result<(), ApiError> {
        // A sleeping group has no slot to refuse a game. Return its menu
        // visitors even when the withdrawal happened during the countdown.
        let mut waiting = book
            .entries
            .values_mut()
            .filter(|t| {
                t.room == Some(self.room.group) && t.menu && !t.game_refused && t.waiting(self.now)
            })
            .peekable();
        if waiting.peek().is_some()
            && !crate::live::menu_game_open(tx, self.desired, self.room.group, None)?
        {
            for ticket in waiting {
                ticket.game_refused = true;
                ticket.ready = false;
            }
        }
        let ids: Vec<_> = book
            .leases
            .iter()
            .filter(|(_, l)| l.view.group == self.room.group)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let Some(mut lease) = book.leases.remove(&id) else {
                continue;
            };
            if self.progress(tx, book, ledger, &mut lease)? {
                book.leases.insert(id, lease);
            }
        }
        if book
            .leases
            .values()
            .any(|l| l.view.group == self.room.group && l.view.phase == MatchPhase::Preparing)
        {
            return Ok(());
        }
        let Some(room) = book
            .rooms
            .get(&self.room.group)
            .filter(|r| !r.locked.is_empty())
        else {
            return Ok(());
        };
        let mut deferred = std::collections::BTreeMap::new();
        let reason = match self.select(tx, book, &room.locked, &mut deferred) {
            Err(reason) => Some(reason),
            Ok(roster) => match self.start(tx, book, ledger, roster)? {
                Some(lease) => {
                    book.leases.insert(lease.view.id, lease);
                    None
                }
                None => Some(Deferred::Capacity),
            },
        };
        // While a refused match closes no slot is free, and its successor may
        // be refused too. Keep telling the players that the game is the
        // problem until an arena runs it.
        let shown = if matches!(reason, None | Some(Deferred::Capacity))
            && book.failures.contains_key(&self.room.group)
        {
            Some(Deferred::Preparation)
        } else {
            reason
        };
        for t in book
            .entries
            .values_mut()
            .filter(|t| t.room == Some(self.room.group))
        {
            t.reason = deferred.get(&t.id).copied().or(shown);
        }
        // A missing teammate or rejected shape may require a new arrival.
        // Reopen without changing the age or sequence of existing members.
        if reason.is_some_and(|r| r != Deferred::Capacity) {
            book.rooms.remove(&self.room.group);
        }
        Ok(())
    }
}

/// The same transaction serializes competing coordinators and all live seats.
pub fn run_once(store: &Store, network: NetworkId, now: Timestamp) -> atoll_store::Result<()> {
    let active = store.read(|tx| {
        Ok(queues::settings(tx, network)?
            .policy
            .rooms
            .iter()
            .any(|r| r.matchmaking.is_some())
            || queues::load(tx, network)?
                .entries
                .values()
                .any(|t| t.expires <= now))
    })?;
    if !active {
        return Ok(());
    }
    store.write(|tx| {
        let policy = queues::settings(tx, network)?.policy;
        let mut book = queues::load(tx, network)?;
        if book.entries.is_empty() && book.leases.is_empty() {
            return Ok(());
        }
        let mut ledger = admission::load(tx, network)?;
        if ledger.available().is_err() {
            return Ok(());
        }
        let original = book.clone();
        // The last detached ticket gets no further position pulse. Reap
        // expired grace even when there are no matchmaking rooms or clients.
        book.expire(now);
        if !policy.rooms.iter().any(|r| r.matchmaking.is_some()) {
            return book.commit(tx, network, &original, policy.lobby, now, None);
        }
        let routes = GetRoutingPolicy {
            network_id: network,
        }
        .query(tx, Boundary::Network(network))?
        .compile()?;
        let snapshot = Snapshot::load(tx, network)?;
        let instances = ListInstances {
            network_id: network,
            group_id: None,
        }
        .project_snapshot(tx, &snapshot, now, false, std::convert::identity)?;
        let replicas: Vec<_> = instances
            .iter()
            .map(|instance| instance.routing_replica(now))
            .collect();
        for room in &policy.rooms {
            let Some(rules) = &room.matchmaking else {
                continue;
            };
            let round = Round {
                network,
                desired: &snapshot.desired,
                lobby: policy.lobby,
                now,
                instances: &instances,
                replicas: &replicas,
                policy: &routes,
                room,
                rules,
                grace: policy.grace_seconds,
            };
            round.tick(tx, &mut book, &mut ledger)?;
        }
        if original != book {
            book.commit(tx, network, &original, policy.lobby, now, None)?;
            tx.put(admission::LEDGER, &network, &ledger, None)?;
        }
        Ok(())
    })
}
