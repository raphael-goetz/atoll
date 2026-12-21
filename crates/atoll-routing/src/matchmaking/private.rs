//! Invitation-only rosters use the same team search as public queues.
//! The host supplies authenticated network-local references and freshly
//! verified queue entries. A selection does not authorize an admission.

use std::{collections::BTreeMap, time::Duration};

use atoll_types::{GroupId, Timestamp, players::PlayerRef};

use super::{Deferred, Entry, Roster, Rules, select};
use crate::seats::ReservationId;

/// Whether a repeated round can grant rewards. Choose this once per series.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayRewards {
    /// Only the first round may grant rewards.
    Disabled,
    /// Repeated rounds may also grant rewards.
    Enabled,
}

/// One sealed challenge, private match or rematch. The host must deduplicate
/// allocation by the round ID and still claim every ticket under its writer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    /// Stable key across retries.
    pub round: ReservationId,
    /// Previous round in this series, if any.
    pub previous: Option<ReservationId>,
    /// Effective reward eligibility for this round.
    pub rewards: bool,
    /// Checked assignment of all accepted tickets.
    pub roster: Roster,
}

/// Reason a private roster did not change.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum Refusal {
    /// Wrong host, invalid invitation or foreign participant.
    #[error("not authorized for this round")]
    Denied,
    /// This invitation cannot be used after its exclusive deadline.
    #[error("invitation expired")]
    Expired,
    /// The round is full, sealed or abandoned.
    #[error("round closed")]
    Closed,
    /// No complete compatible roster yet.
    #[error("deferred: {0:?}")]
    Deferred(Deferred),
}

struct Invitation {
    id: ReservationId,
    until: Timestamp,
}

/// Trusted, in-memory state for up to sixteen named players. Use two seats
/// for a challenge. The first accepted player still present owns the round.
pub struct PrivateRound {
    id: ReservationId,
    group: GroupId,
    rules: Rules,
    policy: ReplayRewards,
    joined: Vec<(PlayerRef, ReservationId)>,
    pending: BTreeMap<PlayerRef, Invitation>,
    previous: Option<(ReservationId, BTreeMap<PlayerRef, ReservationId>)>,
    sealed: Option<Selection>,
    replayed: bool,
}

impl PrivateRound {
    /// Open with the host's verified ticket. No public admission is implied.
    pub fn open(
        group: GroupId,
        rules: Rules,
        host: PlayerRef,
        ticket: ReservationId,
        policy: ReplayRewards,
    ) -> Result<Self, Refusal> {
        if !rules.valid() {
            return Err(Refusal::Deferred(Deferred::Invalid));
        }
        Ok(Self {
            id: ReservationId::generate(),
            group,
            rules,
            policy,
            joined: vec![(host, ticket)],
            pending: BTreeMap::new(),
            previous: None,
            sealed: None,
            replayed: false,
        })
    }

    /// The first participant still present, absent once everyone leaves.
    pub fn host(&self) -> Option<PlayerRef> {
        self.joined.first().map(|p| p.0)
    }

    fn member(&self, player: PlayerRef) -> bool {
        self.joined.iter().any(|(p, _)| *p == player)
    }

    fn available(&self) -> bool {
        !self.joined.is_empty()
            && self.joined.len() < self.rules.seats() as usize
            && self.sealed.is_none()
    }

    /// Invite a named account for up to five minutes. Repeating an invitation
    /// returns its original ID without extending the deadline.
    pub fn invite(
        &mut self,
        actor: PlayerRef,
        player: PlayerRef,
        now: Timestamp,
        ttl: Duration,
    ) -> Result<ReservationId, Refusal> {
        if self.host() != Some(actor)
            || self.member(player)
            || self
                .previous
                .as_ref()
                .is_some_and(|(_, allowed)| !allowed.contains_key(&player))
        {
            return Err(Refusal::Denied);
        }
        if !self.available() {
            return Err(Refusal::Closed);
        }
        self.pending.retain(|_, invite| invite.until > now);
        if let Some(invite) = self.pending.get(&player) {
            return Ok(invite.id);
        }
        if self.pending.len() + self.joined.len() >= self.rules.seats() as usize {
            return Err(Refusal::Closed);
        }
        let until = now
            .checked_add(ttl)
            .filter(|end| *end > now && ttl <= Duration::from_secs(300))
            .ok_or(Refusal::Expired)?;
        let id = ReservationId::generate();
        self.pending.insert(player, Invitation { id, until });
        Ok(id)
    }

    /// Bind an unused ticket to its invited owner. The invite ID alone
    /// cannot authorize a different player or replace an accepted ticket.
    pub fn accept(
        &mut self,
        actor: PlayerRef,
        id: ReservationId,
        ticket: ReservationId,
        now: Timestamp,
    ) -> Result<(), Refusal> {
        if !self.available() {
            return Err(Refusal::Closed);
        }
        let invite = self
            .pending
            .get(&actor)
            .filter(|invite| invite.id == id)
            .ok_or(Refusal::Denied)?;
        if now >= invite.until {
            self.pending.remove(&actor);
            return Err(Refusal::Expired);
        }
        if self.joined.iter().any(|&(_, t)| t == ticket)
            || self
                .previous
                .as_ref()
                .is_some_and(|(_, old)| old.values().any(|t| *t == ticket))
        {
            return Err(Refusal::Denied);
        }
        self.pending.remove(&actor);
        self.joined.push((actor, ticket));
        Ok(())
    }

    /// When the host leaves, transfer control in acceptance order and
    /// revoke any outstanding invitations issued by the previous host.
    pub fn leave(&mut self, actor: PlayerRef) -> Result<(), Refusal> {
        if self.sealed.is_some() {
            return Err(Refusal::Closed);
        }
        let index = self
            .joined
            .iter()
            .position(|&(p, _)| p == actor)
            .ok_or(Refusal::Denied)?;
        self.joined.remove(index);
        if index == 0 {
            self.pending.clear();
        }
        Ok(())
    }

    /// Seal exactly the invited roster against current party membership.
    /// No outsider, even in a mixed party, may be silently substituted.
    pub fn seal(&mut self, actor: PlayerRef, entries: &[Entry<'_>]) -> Result<Selection, Refusal> {
        if self.host() != Some(actor) {
            return Err(Refusal::Denied);
        }
        if let Some(selection) = &self.sealed {
            return Ok(selection.clone());
        }
        if self.joined.len() != self.rules.seats() as usize {
            return Err(Refusal::Deferred(Deferred::Population));
        }
        if entries.len() > self.joined.len()
            || entries.iter().any(|entry| {
                entry.group != self.group
                    || entry.rules != &self.rules
                    || entry.players.len() > self.joined.len()
                    || entry
                        .players
                        .iter()
                        .any(|player| !self.joined.iter().any(|&(_, t)| t == player.id))
            })
        {
            return Err(Refusal::Denied);
        }
        let roster = select(self.group, &self.rules, entries).map_err(Refusal::Deferred)?;
        let selection = Selection {
            round: self.id,
            previous: self.previous.as_ref().map(|(round, _)| *round),
            rewards: self.previous.is_none() || self.policy == ReplayRewards::Enabled,
            roster,
        };
        self.sealed = Some(selection.clone());
        Ok(selection)
    }

    /// After completion a participant can request another round. Every
    /// returning player must accept again with a fresh ticket. The mode,
    /// eligible accounts and replay reward policy follow the prior round.
    pub fn rematch(&mut self, actor: PlayerRef, ticket: ReservationId) -> Result<Self, Refusal> {
        if self.replayed {
            return Err(Refusal::Closed);
        }
        if self.sealed.is_none()
            || !self.member(actor)
            || self.joined.iter().any(|&(_, t)| t == ticket)
        {
            return Err(Refusal::Denied);
        }
        let mut next = Self::open(self.group, self.rules.clone(), actor, ticket, self.policy)?;
        next.previous = Some((self.id, self.joined.iter().copied().collect()));
        self.replayed = true;
        Ok(next)
    }
}
