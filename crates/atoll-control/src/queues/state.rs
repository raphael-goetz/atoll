mod lobby;
pub(crate) mod matching;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_routing::{
    matchmaking::Deferred,
    seats::{Claim, Ledger, Member, ReservationId, SeatError},
};
use atoll_store::{
    WriteTx,
    insights::{self, Fact},
};
use atoll_types::{GroupId, NetworkId, PlayerId, Timestamp, players::SessionEpoch};
use serde::{Deserialize, Serialize};

use super::{
    Attachment, Countdown, Entrance, MatchFailure, Position, QueuePolicy, QueueView, TicketView,
};

const LEASE_SECONDS: u32 = 30;
const ROSTER_SECONDS: u32 = 60;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Ticket {
    #[serde(default)]
    reference: Option<atoll_types::players::PlayerRef>,
    #[serde(default)]
    party: Option<atoll_routing::seats::PartyRevision>,
    #[serde(default)]
    facts: atoll_routing::matchmaking::Facts,
    #[serde(default)]
    offer: Option<matching::Offer>,
    #[serde(default)]
    reason: Option<atoll_routing::matchmaking::Deferred>,
    id: ReservationId,
    owner: SessionEpoch,
    epoch: SessionEpoch,
    sequence: u64,
    arrived: Timestamp,
    priority: u8,
    room: Option<GroupId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    menu: bool,
    // Keep an issued migration proof valid, but fence a renewal that
    // outlived its socket. A heartbeat lapse alone does not set this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    detached: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    game_refused: bool,
    live_until: Timestamp,
    expires: Timestamp,
    ready: bool,
    rank: Option<u32>,
    connecting: Option<ReservationId>,
}

impl Ticket {
    fn waiting(&self, now: Timestamp) -> bool {
        self.live_until > now && self.connecting.is_none()
    }

    fn rank(&self, now: Timestamp) -> Option<u32> {
        self.rank.filter(|_| self.waiting(now))
    }

    fn age(&self, now: Timestamp) -> u64 {
        now.duration_since(self.arrived)
            .unwrap_or_default()
            .as_secs()
    }

    fn score(&self, policy: &QueuePolicy, now: Timestamp) -> u64 {
        let aging = self
            .age(now)
            .checked_div(policy.aging_seconds.into())
            .unwrap_or_default();
        (u64::from(self.priority) + aging).min(255)
    }

    fn renew(&mut self, policy: &QueuePolicy, now: Timestamp) {
        self.live_until = after(now, LEASE_SECONDS);
        let expires = after(self.live_until, policy.grace_seconds);
        self.expires = if self.connecting.is_some() {
            self.expires.max(expires)
        } else {
            expires
        };
    }
}

fn after(now: Timestamp, seconds: u32) -> Timestamp {
    now.checked_add(Duration::from_secs(seconds.into()))
        .unwrap_or(now)
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Book {
    #[serde(default)]
    leases: BTreeMap<ReservationId, matching::Lease>,
    sequence: u64,
    rankings: u64,
    ranked: Option<Timestamp>,
    entries: BTreeMap<PlayerId, Ticket>,
    rooms: BTreeMap<GroupId, Countdown>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    failures: BTreeMap<GroupId, MatchFailure>,
}

impl Book {
    // Keep ticket order and age, but discard the previous build's countdown
    // and matchmaking decisions before applying its successor's thresholds.
    pub(crate) fn reset_room(&mut self, group: GroupId) {
        self.rooms.remove(&group);
        self.failures.remove(&group);
        for ticket in self.entries.values_mut().filter(|t| t.room == Some(group)) {
            ticket.reason = None;
        }
    }

    // A ticket survives retries, reattachments and failed holds. Only its
    // removal closes a wait. The original ID distinguishes expiry followed
    // by a new arrival from a reconnect under the same player key.
    pub(crate) fn commit(
        &self,
        tx: &mut WriteTx,
        network: NetworkId,
        before: &Self,
        lobby: Option<GroupId>,
        now: Timestamp,
        admitted: Option<PlayerId>,
    ) -> atoll_store::Result<()> {
        if self == before {
            return Ok(());
        }
        let issued = self.sequence.saturating_sub(before.sequence);
        if before.entries.len() as u64 + issued > self.entries.len() as u64 {
            for (player, ticket) in &before.entries {
                if self
                    .entries
                    .get(player)
                    .is_some_and(|next| next.id == ticket.id)
                {
                    continue;
                }
                let abandoned = admitted != Some(*player) && !self.started(ticket.id);
                let at = if abandoned {
                    ticket.expires.min(now)
                } else {
                    now
                };
                let fact = Fact::Queue {
                    group: ticket.room.or(lobby),
                    seconds: ticket.age(at),
                    abandoned,
                };
                insights::record(tx, network, ticket.id, at, fact)?;
            }
        }
        super::save(tx, network, self)
    }

    pub(crate) fn active(&self, now: Timestamp) -> bool {
        !self.leases.is_empty() || self.entries.values().any(|ticket| ticket.expires > now)
    }

    /// Resolve under the queue writer before checking sanctions or parties.
    /// A player reconnecting at the lobby address still owns their menu
    /// ticket until grace expires. An empty address always asks for a lobby.
    /// `lobby` says whether a fallback has one to wait for.
    pub(crate) fn address<'a>(
        &self,
        policy: &'a QueuePolicy,
        now: Timestamp,
        player: PlayerId,
        entrance: &'a Entrance,
        lobby: bool,
    ) -> Result<&'a str, SeatError> {
        let group = match entrance {
            Entrance::Menu { group } => *group,
            Entrance::Resume { ticket } => self
                .entries
                .get(&player)
                .filter(|t| {
                    ticket.player == player
                        && ticket.owner == t.owner
                        && t.menu
                        && t.expires > now
                        && !self.started(t.id)
                })
                .and_then(|t| t.room)
                .ok_or(SeatError::Expired)?,
            Entrance::Fallback { host } => {
                // A failed handoff keeps the original ticket. Once play
                // began the ticket is spent, even if its lease has closed.
                let Some(group) = self
                    .entries
                    .get(&player)
                    .filter(|t| t.expires > now && !self.started(t.id))
                    .and_then(|t| t.room)
                else {
                    return Ok(if lobby { "" } else { host });
                };
                group
            }
            Entrance::Address(host) => {
                if host.is_empty() || policy.room(host).is_some() {
                    return Ok(host);
                }
                let Some(group) = self
                    .entries
                    .get(&player)
                    .filter(|t| t.menu && t.expires > now)
                    .and_then(|t| t.room)
                else {
                    return Ok(host);
                };
                group
            }
        };
        let room = policy
            .rooms
            .iter()
            .find(|r| r.group == group)
            .ok_or(SeatError::Ineligible)?;
        // A host with a trailing dot can normalize to another virtual host.
        if policy.room(&room.host).is_none_or(|r| r.group != group) {
            return Err(SeatError::Ineligible);
        }
        Ok(&room.host)
    }

    pub(crate) fn join(
        &mut self,
        policy: &QueuePolicy,
        now: Timestamp,
        member: Member,
        host: &str,
        permissions: &[String],
    ) -> Result<Attachment, SeatError> {
        self.advance(policy, now);
        let room = policy.room(host);
        let group = room.map(|r| r.group);
        let prior = self.entries.get(&member.player);
        // A player whose handoff failed asks again before the match has noticed. They keep
        // their ticket until the round runs.
        if prior.is_some_and(|t| t.room != group)
            || prior.is_none() && group.is_some() && self.matched(member.player)
        {
            return Err(SeatError::Ineligible);
        }
        if prior.is_none() {
            if self.entries.len() >= 65536 {
                return Err(SeatError::GlobalFull);
            }
            let capacity = room.map_or(policy.capacity, super::RoomPolicy::queue_depth);
            // A frozen managed roster cannot grow. A new ticket waits for
            // the next selection, including a partner needed by this one.
            let locked = room.is_some_and(|rule| {
                rule.matchmaking.is_none()
                    && self
                        .rooms
                        .get(&rule.group)
                        .is_some_and(|r| !r.locked.is_empty())
            });
            if self.entries.values().filter(|t| t.room == group).count() >= capacity as usize
                || locked
            {
                // Only a mode refusal can fall back to the network queue.
                return Err(if room.is_some() {
                    SeatError::Full
                } else {
                    SeatError::GlobalFull
                });
            }
            self.sequence = self.sequence.checked_add(1).ok_or(SeatError::Unavailable)?;
        }
        let owner = SessionEpoch::generate();
        let ticket = self.entries.entry(member.player).or_insert_with(|| Ticket {
            reference: member.reference,
            party: None,
            facts: Default::default(),
            offer: None,
            reason: None,
            id: ReservationId::generate(),
            owner,
            epoch: member.epoch,
            sequence: self.sequence,
            priority: 0,
            arrived: now,
            room: group,
            menu: false,
            detached: false,
            game_refused: false,
            ready: false,
            rank: None,
            live_until: now,
            expires: now,
            connecting: None,
        });
        ticket.reference = member.reference;
        ticket.owner = owner;
        ticket.epoch = member.epoch;
        ticket.detached = false;
        ticket.priority = permissions
            .iter()
            .filter_map(|p| policy.priorities.get(p))
            .copied()
            .max()
            .unwrap_or(0);
        ticket.ready = false;
        ticket.connecting = None;
        ticket.offer = None;
        ticket.renew(policy, now);
        Ok(Attachment {
            player: member.player,
            owner,
        })
    }

    /// A handoff can preserve only an uncommitted, live ticket. Reading this
    /// proof neither advances the queue nor extends its reconnect deadline.
    pub(crate) fn transferable(
        &self,
        key: Attachment,
        member: Member,
        now: Timestamp,
    ) -> Result<bool, SeatError> {
        if key.player != member.player {
            return Err(SeatError::Stale);
        }
        let Some(ticket) = self
            .entries
            .get(&member.player)
            .filter(|ticket| ticket.expires > now)
        else {
            return Ok(false);
        };
        if ticket.owner != key.owner
            || ticket.epoch != member.epoch
            || ticket.reference != member.reference
            || ticket.connecting.is_some()
            || ticket.offer.is_some()
        {
            return Err(SeatError::Stale);
        }
        Ok(true)
    }

    fn ticket(&mut self, key: Attachment) -> Result<&mut Ticket, SeatError> {
        self.entries
            .get_mut(&key.player)
            .filter(|t| t.owner == key.owner)
            .ok_or(SeatError::Stale)
    }

    pub(crate) fn mark_menu(&mut self, key: Attachment) -> Result<(), SeatError> {
        self.ticket(key)?.menu = true;
        Ok(())
    }

    /// Keep the attachment itself stable. A lost renewal reply can then be
    /// retried without losing the ticket or orphaning a replacement.
    pub(crate) fn resume_menu(
        &mut self,
        key: Attachment,
        member: Member,
        policy: &QueuePolicy,
        now: Timestamp,
    ) -> Result<Attachment, SeatError> {
        let ticket = self.ticket(key)?;
        if key.player != member.player
            || ticket.epoch != member.epoch
            || ticket.reference != member.reference
            || !ticket.menu
            || ticket.detached
            || ticket.expires <= now
        {
            return Err(SeatError::Expired);
        }
        if ticket.live_until <= now {
            ticket.ready = false;
            ticket.connecting = None;
            ticket.offer = None;
            ticket.renew(policy, now);
        }
        Ok(key)
    }

    pub(crate) fn abandon_previous_menu(&mut self, member: Member) {
        if self.entries.get(&member.player).is_some_and(|ticket| {
            ticket.menu && ticket.reference == member.reference && ticket.epoch != member.epoch
        }) {
            self.entries.remove(&member.player);
        }
    }

    pub(crate) fn leave(
        &mut self,
        policy: &QueuePolicy,
        now: Timestamp,
        key: Attachment,
        retain: bool,
    ) {
        let Ok(ticket) = self.ticket(key) else { return };
        if retain && ticket.menu {
            ticket.detached = true;
        }
        if retain && ticket.live_until <= now {
            return;
        }
        ticket.ready = false;
        ticket.connecting = None;
        ticket.offer = None;
        ticket.live_until = now;
        ticket.expires = if retain {
            after(now, policy.grace_seconds)
        } else {
            now
        };
        self.advance(policy, now);
    }

    pub(crate) fn restart(&mut self, policy: &QueuePolicy, now: Timestamp) {
        for ticket in self.entries.values_mut().filter(|t| t.live_until > now) {
            ticket.ready = false;
            ticket.connecting = None;
            ticket.offer = None;
            ticket.live_until = now;
            ticket.expires = after(now, policy.grace_seconds);
        }
        self.advance(policy, now);
    }

    pub(super) fn expire(&mut self, now: Timestamp) {
        self.entries.retain(|_, t| t.expires > now);
    }

    fn advance(&mut self, policy: &QueuePolicy, now: Timestamp) {
        self.expire(now);
        self.rooms
            .retain(|group, _| policy.rooms.iter().any(|rule| *group == rule.group));
        self.failures
            .retain(|group, _| policy.rooms.iter().any(|rule| *group == rule.group));
        let mut ready = BTreeMap::<_, Vec<_>>::new();
        let mut present = BTreeSet::new();
        for t in self.entries.values() {
            if let Some(group) = t.room
                && t.waiting(now)
                && t.ready
            {
                ready.entry(group).or_default().push((t.sequence, t.id));
                present.insert(t.id);
            }
        }
        let mut expired = BTreeSet::new();
        for rule in &policy.rooms {
            let room = self.rooms.entry(rule.group).or_default();
            if !room.locked.is_empty() {
                let intact = room.locked.iter().all(|id| present.contains(id));
                if room.deadline.is_some_and(|end| now >= end) {
                    // Only the frozen participants time out. Pending readiness,
                    // reconnect grace and in-flight transfers retain ownership.
                    if rule.matchmaking.is_none() && intact {
                        expired.extend(room.locked.iter().copied());
                    }
                    *room = Countdown::default();
                    continue;
                }
                if intact {
                    continue;
                }
                // A missing participant invalidates the whole pre-allocation
                // roster. Everyone else keeps their original ticket.
                *room = Countdown::default();
            }
            let roster = ready.entry(rule.group).or_default();
            let count = roster.len() as u32;
            if count < rule.minimum {
                room.deadline = None;
                continue;
            }
            let end = room
                .deadline
                .get_or_insert_with(|| after(now, rule.countdown_seconds));
            if count >= rule.shorten_at {
                *end = (*end).min(after(now, rule.short_seconds));
            }
            if now >= *end {
                roster.sort_unstable();
                room.locked = roster.iter().map(|(_, id)| *id).collect();
                room.deadline = Some(after(now, ROSTER_SECONDS));
            }
        }
        if !expired.is_empty() {
            self.entries
                .retain(|_, t| t.connecting.is_some() || !expired.contains(&t.id));
        }
        if self.entries.is_empty()
            || self
                .ranked
                .is_some_and(|at| now < after(at, policy.update_seconds))
        {
            return;
        }
        let mut lines = BTreeMap::<_, Vec<_>>::new();
        for (player, ticket) in &mut self.entries {
            ticket.rank = None;
            if ticket.waiting(now) {
                lines.entry(ticket.room).or_default().push((
                    Reverse(ticket.score(policy, now)),
                    ticket.sequence,
                    *player,
                ));
            }
        }
        for line in lines.values_mut() {
            line.sort_unstable();
            for (index, (_, _, player)) in line.iter().enumerate() {
                if let Some(ticket) = self.entries.get_mut(player) {
                    ticket.rank = Some(index as u32 + 1);
                }
            }
        }
        self.ranked = Some(now);
        self.rankings = self.rankings.saturating_add(1);
    }

    fn eligible(&self, policy: &QueuePolicy, now: Timestamp, ticket: &Ticket) -> bool {
        if ticket.live_until <= now
            || !ticket.ready
            || ticket.rank != Some(1)
            || ticket.connecting.is_some()
        {
            return false;
        }
        let Some(group) = ticket.room else {
            return true;
        };
        // Multi-player rosters are handed off intact to the match allocator.
        // A solo room can use the existing single-seat placement path.
        policy
            .rooms
            .iter()
            .any(|r| r.group == group && r.capacity == 1 && r.matchmaking.is_none())
            && self
                .rooms
                .get(&group)
                .is_some_and(|r| r.locked == [ticket.id] && r.deadline.is_some_and(|end| now < end))
    }

    /// The last ranking of everyone who still waits.
    pub(crate) fn ranks(&self, now: Timestamp) -> BTreeMap<PlayerId, u32> {
        self.entries
            .iter()
            .filter_map(|(player, ticket)| Some((*player, ticket.rank(now)?)))
            .collect()
    }

    pub(crate) fn poll(
        &mut self,
        policy: &QueuePolicy,
        now: Timestamp,
        waiters: &[(Attachment, bool)],
    ) -> Vec<Result<Position, SeatError>> {
        for &(key, ready) in waiters {
            if let Ok(ticket) = self.ticket(key)
                && ticket.live_until > now
            {
                // A late keepalive cannot enroll a refused player in a
                // second round before the proxy reads the first result.
                ticket.ready |= ready && !ticket.game_refused;
                if ticket.live_until <= after(now, LEASE_SECONDS / 2) {
                    ticket.renew(policy, now);
                }
            }
        }
        self.advance(policy, now);
        // A managed room freezes candidates before a server is available.
        // Only the selected tickets own a match. Unmanaged rooms hand off
        // their entire frozen roster directly.
        let preparing = policy
            .rooms
            .iter()
            .filter(|rule| rule.matchmaking.is_none())
            .filter_map(|rule| self.rooms.get(&rule.group))
            .flat_map(|room| room.locked.iter().copied())
            .chain(self.preparing_tickets())
            .collect();
        waiters
            .iter()
            .map(|(key, _)| self.position(policy, now, *key, &preparing))
            .collect()
    }

    fn position(
        &self,
        policy: &QueuePolicy,
        now: Timestamp,
        key: Attachment,
        preparing: &BTreeSet<ReservationId>,
    ) -> Result<Position, SeatError> {
        let ticket = self.entries.get(&key.player).ok_or(SeatError::Expired)?;
        if ticket.owner != key.owner {
            return Err(SeatError::Stale);
        }
        if ticket.live_until <= now {
            return Err(SeatError::Expired);
        }
        let rule = ticket
            .room
            .and_then(|group| policy.rooms.iter().find(|r| r.group == group));
        let room = ticket.room.and_then(|group| self.rooms.get(&group));
        // Once candidates freeze, the deadline bounds their lease. It is
        // no longer the countdown players should see.
        let remaining = if preparing.contains(&ticket.id) {
            Some(0)
        } else {
            room.filter(|r| r.locked.is_empty())
                .and_then(|r| r.deadline)
                .filter(|&end| end > now)
                .and_then(|end| end.duration_since(now))
                .map(|left| left.as_secs() + u64::from(left.subsec_nanos() != 0))
        };
        let deferred = match ticket.reason {
            None | Some(Deferred::Capacity) => (ticket.waiting(now)
                && remaining.is_none()
                && room.is_some_and(|r| {
                    r.deadline.is_some_and(|end| end <= now)
                        || (!r.locked.is_empty() && rule.is_some_and(|r| r.matchmaking.is_some()))
                }))
            .then_some(Deferred::Capacity),
            reason => reason,
        };
        Ok(Position {
            game_refused: ticket.game_refused,
            menu_host: rule.filter(|_| ticket.menu).map(|r| r.host.clone()),
            deferred,
            offer: ticket
                .offer
                .as_ref()
                .map(|offer| (offer.request, offer.claim.target.clone())),
            rank: ticket.rank(now),
            group: ticket.room.or(policy.lobby),
            room: ticket.room.is_some(),
            remaining,
            may_try: ticket.offer.is_some() || self.eligible(policy, now, ticket),
        })
    }

    pub(crate) fn allows(
        &self,
        policy: &QueuePolicy,
        now: Timestamp,
        member: Member,
        host: &str,
        group: &str,
    ) -> bool {
        if let Some(ticket) = self.entries.get(&member.player).filter(|t| t.expires > now) {
            return ticket.epoch == member.epoch
                && self.eligible(policy, now, ticket)
                && ticket
                    .room
                    .or(policy.lobby)
                    .is_none_or(|id| group == id.to_string())
                && !policy
                    .rooms
                    .iter()
                    .any(|r| group == r.group.to_string() && Some(r.group) != ticket.room);
        }
        policy.room(host).is_none()
            && !policy.rooms.iter().any(|r| group == r.group.to_string())
            && !self
                .entries
                .values()
                .any(|t| t.room.is_none() && t.waiting(now))
    }

    pub(crate) fn bind(
        &mut self,
        player: PlayerId,
        party: Option<atoll_routing::seats::PartyRevision>,
        facts: atoll_routing::matchmaking::Facts,
    ) {
        if let Some(t) = self.entries.get_mut(&player) {
            t.party = party;
            t.facts = facts;
        }
    }

    pub(crate) fn offer(
        &self,
        member: Member,
        id: atoll_routing::seats::RequestId,
        now: Timestamp,
    ) -> Option<Claim> {
        let ticket = self.entries.get(&member.player)?;
        let offer = ticket.offer.as_ref()?;
        (offer.request == id
            && offer.claim.member == member
            && ticket.ready
            && ticket.live_until > now
            && offer.claim.expires_at > now)
            .then(|| offer.claim.clone())
    }

    pub(crate) fn protected(
        &self,
        instance: atoll_types::InstanceId,
        generation: u64,
        slot: Option<u32>,
    ) -> bool {
        self.leases.values().any(|lease| {
            lease.view.instance == instance
                && lease.view.generation == generation
                && (lease.view.phase != super::MatchPhase::Running
                    || slot.is_some() && slot == lease.view.slot)
        })
    }

    pub(crate) fn connecting(&self) -> bool {
        self.entries.values().any(|t| t.connecting.is_some())
    }

    /// A hold can expire or be fenced by a new generation without a normal
    /// release. An uncertain arrival still has a named charge in the ledger.
    pub(crate) fn reconcile(&mut self, ledger: &Ledger, now: Timestamp) {
        let charged: BTreeSet<_> = ledger
            .claims(now)
            .map(|(claim, _)| (claim.member.player, claim.reservation))
            .collect();
        for (player, ticket) in &mut self.entries {
            if ticket
                .connecting
                .is_some_and(|id| !charged.contains(&(*player, id)))
            {
                ticket.connecting = None;
                ticket.offer = None;
            }
        }
    }

    pub(crate) fn allocated(&mut self, claim: &Claim) -> bool {
        let Some(ticket) = self.entries.get_mut(&claim.member.player) else {
            return false;
        };
        if ticket.epoch != claim.member.epoch {
            return false;
        }
        ticket.connecting = Some(claim.reservation);
        // Keep ownership through a long pack application window.
        ticket.live_until = ticket.live_until.max(claim.expires_at);
        ticket.expires = ticket.expires.max(claim.expires_at);
        true
    }

    pub(crate) fn settled(&mut self, claim: &Claim, arrived: bool) -> bool {
        let Some(ticket) = self.entries.get_mut(&claim.member.player) else {
            return false;
        };
        if ticket.connecting != Some(claim.reservation) {
            return false;
        }
        if arrived && claim.placement.is_some() {
            // Until the whole roster starts this is still the original
            // wait. Detach the old limbo socket and keep the seat charged.
            if ticket.offer.take().is_some() {
                ticket.owner = SessionEpoch::generate();
                ticket.ready = false;
                ticket.live_until = ticket.arrived;
            }
            return false;
        } else if arrived {
            self.entries.remove(&claim.member.player);
        } else {
            ticket.connecting = None;
            ticket.offer = None;
        }
        true
    }

    pub(crate) fn dedicated(
        &self,
        group: GroupId,
    ) -> impl Iterator<Item = (atoll_types::InstanceId, u64)> + '_ {
        self.leases
            .values()
            .filter(move |lease| {
                lease.view.group == group && lease.view.phase != super::MatchPhase::Closing
            })
            .map(|lease| (lease.view.instance, lease.view.generation))
    }

    pub(crate) fn queued_rounds(&self, group: GroupId, players: u64, seats: u32) -> u64 {
        // Pending arena creates already consume a slot in the runtime forecast.
        let preparing: u64 = self
            .leases
            .values()
            .filter(|l| l.view.group == group && l.view.phase == super::MatchPhase::Preparing)
            .map(|l| u64::from(l.view.players))
            .sum();
        players
            .saturating_sub(preparing)
            .div_ceil(u64::from(seats.max(1)))
    }

    pub(crate) fn demand(&self, group: GroupId, lobby: Option<GroupId>, now: Timestamp) -> u64 {
        self.entries
            .values()
            .filter(|t| {
                t.live_until > now
                    && t.ready
                    && t.room.or(lobby) == Some(group)
                    && t.connecting.is_none()
            })
            .count() as u64
    }

    pub(crate) fn counts(&self, now: Timestamp) -> QueueView {
        let mut view = QueueView::default();
        for t in self.entries.values().filter(|t| t.expires > now) {
            let detached = t.live_until <= now;
            if detached {
                view.retained += 1;
            } else if t.connecting.is_some() {
                view.connecting += 1;
            } else {
                view.queued += 1;
                view.oldest_seconds = view.oldest_seconds.max(t.age(now));
            }
        }
        view
    }

    pub(crate) fn inspect(&self, now: Timestamp) -> QueueView {
        let mut view = QueueView {
            matches: self.leases.values().map(|l| l.view.clone()).collect(),
            rankings: self.rankings,
            rooms: self.rooms.clone(),
            failures: self.failures.clone(),
            ..self.counts(now)
        };
        for t in self.entries.values().filter(|t| t.expires > now) {
            let detached = t.live_until <= now;
            view.tickets.push(TicketView {
                deferred: t.reason,
                ticket: t.id,
                room: t.room,
                sequence: t.sequence,
                rank: t.rank(now),
                age_seconds: t.age(now),
                ready: t.ready,
                detached,
                connecting: t.connecting.is_some(),
            });
        }
        view.tickets.sort_by_key(|t| t.sequence);
        view
    }
}
