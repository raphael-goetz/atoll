//! One bounded party. The surrounding transaction checks the player's
//! membership index and contact policy, then persists both sides together.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_types::{
    ApiError, Timestamp,
    players::PlayerRef,
    social::{InviteId, PartyAction, PartyId, PartyInvite, PartyRoster, PartyView},
};
use serde::{Deserialize, Serialize};

use crate::unavailable;

const MAX_MEMBERS: usize = 16;
const MAX_INVITES: usize = 32;
const INVITE_TTL: Duration = Duration::from_secs(60);
const RECONNECT_GRACE: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Party {
    roster: PartyRoster,
    muted: BTreeSet<PlayerRef>,
    invites: Vec<PartyInvite>,
}

impl Party {
    pub(crate) fn new(id: PartyId, leader: PlayerRef) -> Self {
        Self {
            roster: PartyRoster {
                party: id,
                revision: 1,
                leader,
                members: vec![leader],
                reconnecting: BTreeMap::new(),
            },
            muted: BTreeSet::new(),
            invites: Vec::new(),
        }
    }

    pub(crate) fn id(&self) -> PartyId {
        self.roster.party
    }

    pub(crate) fn leader(&self) -> PlayerRef {
        self.roster.leader
    }

    pub(crate) fn revision(&self) -> u64 {
        self.roster.revision
    }

    pub(crate) fn members(&self) -> &[PlayerRef] {
        &self.roster.members
    }

    pub(crate) fn invites(&self) -> &[PartyInvite] {
        &self.invites
    }

    pub(crate) fn muted(&self, player: PlayerRef) -> bool {
        self.muted.contains(&player)
    }

    pub(crate) fn roster(&self) -> PartyRoster {
        self.roster.clone()
    }

    pub(crate) fn view(&self, viewer: PlayerRef, visible: impl Fn(PlayerRef) -> bool) -> PartyView {
        let members: Vec<_> = self
            .members()
            .iter()
            .copied()
            .filter(|&p| p == viewer || visible(p))
            .collect();
        PartyView {
            party: self.id(),
            revision: self.revision(),
            leader: members.contains(&self.leader()).then_some(self.leader()),
            muted: members.iter().copied().filter(|&p| self.muted(p)).collect(),
            members,
            invites: self
                .invites()
                .iter()
                .copied()
                .filter(|i| viewer == self.leader() && visible(i.recipient))
                .collect(),
        }
    }

    fn advance(&mut self) -> Result<(), ApiError> {
        self.roster.revision = self.revision().checked_add(1).ok_or_else(unavailable)?;
        Ok(())
    }

    fn promote(&mut self, leader: PlayerRef) {
        self.roster.leader = leader;
        self.muted.remove(&leader);
        // The new leader has neither issued nor approved these offers.
        self.invites.clear();
    }

    fn require_other(&self, member: PlayerRef) -> Result<(), ApiError> {
        if self.leader() == member || !self.members().contains(&member) {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Apply to a current party after processing deadlines. Empty membership
    /// tells the caller to delete the party and all of its secondary indexes.
    pub(crate) fn apply(
        &mut self,
        actor: PlayerRef,
        action: &PartyAction,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        if self.members().is_empty() {
            return Err(unavailable());
        }
        match *action {
            PartyAction::Accept { party, invite } | PartyAction::Decline { party, invite } => {
                let index = self
                    .invites
                    .iter()
                    .position(|i| {
                        i.party == party
                            && i.id == invite
                            && i.recipient == actor
                            && now < i.expires_at
                    })
                    .ok_or_else(unavailable)?;
                if matches!(action, PartyAction::Accept { .. }) {
                    if self.members().len() >= MAX_MEMBERS || self.members().contains(&actor) {
                        return Err(unavailable());
                    }
                    self.advance()?;
                    self.roster.members.push(actor);
                }
                self.invites.remove(index);
            }
            PartyAction::Leave if self.members().contains(&actor) => {
                self.remove(actor)?;
            }
            _ if actor != self.leader() => return Err(unavailable()),
            PartyAction::Invite { request } => {
                let recipient = request.recipient;
                if self.members().len() >= MAX_MEMBERS
                    || self.invites.len() >= MAX_INVITES
                    || self.members().contains(&recipient)
                    || self.invites.iter().any(|i| i.recipient == recipient)
                {
                    return Err(unavailable());
                }
                self.invites.push(PartyInvite {
                    id: InviteId::generate(),
                    party: self.id(),
                    inviter: actor,
                    recipient,
                    expires_at: now.checked_add(INVITE_TTL).ok_or_else(unavailable)?,
                });
            }
            PartyAction::Revoke { invite } => {
                let index = self
                    .invites
                    .iter()
                    .position(|i| i.id == invite && now < i.expires_at)
                    .ok_or_else(unavailable)?;
                self.invites.remove(index);
            }
            PartyAction::Kick { member } => {
                self.require_other(member)?;
                self.remove(member)?;
            }
            PartyAction::Transfer { member } => {
                self.require_other(member)?;
                self.advance()?;
                self.promote(member);
            }
            PartyAction::Disband => {
                self.advance()?;
                self.roster.members.clear();
                self.roster.reconnecting.clear();
                self.muted.clear();
                self.invites.clear();
            }
            PartyAction::Mute { member, muted } => {
                self.require_other(member)?;
                let changed = if muted {
                    self.muted.insert(member)
                } else {
                    self.muted.remove(&member)
                };
                if !changed {
                    return Err(unavailable());
                }
            }
            PartyAction::Create | PartyAction::Leave => return Err(unavailable()),
        }
        Ok(())
    }

    pub(crate) fn remove(&mut self, player: PlayerRef) -> Result<bool, ApiError> {
        if !self.members().contains(&player) {
            let before = self.invites.len();
            self.invites.retain(|i| i.recipient != player);
            return Ok(self.invites.len() != before);
        }
        self.advance()?;
        self.roster.members.retain(|&p| p != player);
        self.muted.remove(&player);
        self.roster.reconnecting.remove(&player);
        if self.leader() == player {
            // Join order breaks ties. Prefer a connected successor, retaining
            // an offline member's seat if the whole group lost its connection.
            let members = self.members();
            if let Some(&next) = members
                .iter()
                .find(|p| !self.roster.reconnecting.contains_key(*p))
                .or_else(|| members.first())
            {
                self.promote(next);
            } else {
                self.invites.clear();
            }
        }
        Ok(true)
    }

    pub(crate) fn block(&mut self, a: PlayerRef, b: PlayerRef) -> bool {
        let before = self.invites.len();
        self.invites
            .retain(|i| (i.inviter, i.recipient) != (a, b) && (i.inviter, i.recipient) != (b, a));
        self.invites.len() != before
    }

    pub(crate) fn session(
        &mut self,
        player: PlayerRef,
        online: bool,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        self.expire(now)?;
        if self.members().contains(&player) {
            if online {
                self.roster.reconnecting.remove(&player);
            } else {
                let deadline = now.checked_add(RECONNECT_GRACE).ok_or_else(unavailable)?;
                self.roster.reconnecting.entry(player).or_insert(deadline);
            }
        }
        Ok(())
    }

    pub(crate) fn next_deadline(&self) -> Option<Timestamp> {
        self.roster
            .reconnecting
            .values()
            .copied()
            .chain(self.invites.iter().map(|i| i.expires_at))
            .min()
    }

    pub(crate) fn expire(&mut self, now: Timestamp) -> Result<bool, ApiError> {
        let before = self.invites.len();
        self.invites.retain(|i| i.expires_at > now);
        let mut changed = self.invites.len() != before;
        let expired: Vec<_> = self
            .roster
            .reconnecting
            .iter()
            .filter_map(|(&p, &deadline)| (deadline <= now).then_some(p))
            .collect();
        for player in expired {
            changed |= self.remove(player)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::social::InviteRequest;

    fn offer(
        party: &mut Party,
        recipient: PlayerRef,
        now: Timestamp,
    ) -> Result<PartyAction, ApiError> {
        party.apply(
            party.leader(),
            &PartyAction::Invite {
                request: InviteRequest { recipient },
            },
            now,
        )?;
        let invite = party.invites().last().ok_or_else(unavailable)?;
        Ok(PartyAction::Accept {
            party: party.id(),
            invite: invite.id,
        })
    }

    fn join(party: &mut Party, now: Timestamp) -> Result<PlayerRef, ApiError> {
        let member = PlayerRef::generate();
        let action = offer(party, member, now)?;
        party.apply(member, &action, now)?;
        Ok(member)
    }

    #[test]
    fn only_the_current_leader_manages_this_roster() -> Result<(), ApiError> {
        let now = Timestamp::now();
        let leader = PlayerRef::generate();
        let mut party = Party::new(PartyId::generate(), leader);
        let member = join(&mut party, now)?;
        let other = join(&mut party, now)?;
        let stranger = PlayerRef::generate();
        let stale = offer(&mut party, stranger, now)?;
        let mute = PartyAction::Mute {
            member,
            muted: true,
        };
        assert!(party.apply(other, &mute, now).is_err());
        assert!(
            party
                .apply(leader, &PartyAction::Kick { member: stranger }, now)
                .is_err()
        );
        assert!(
            party
                .apply(leader, &PartyAction::Kick { member: leader }, now)
                .is_err()
        );
        party.apply(leader, &mute, now)?;
        assert!(party.muted(member));
        assert_eq!(party.revision(), 3);
        let view = party.view(other, |_| false);
        assert_eq!(view.members, [other]);
        assert_eq!(view.leader, None);
        assert!(view.invites.is_empty() && view.muted.is_empty());
        assert!(party.view(leader, |p| p != stranger).invites.is_empty());
        assert_eq!(party.view(leader, |_| true).invites.len(), 1);
        party.apply(leader, &PartyAction::Transfer { member }, now)?;
        assert_eq!(party.leader(), member);
        assert!(!party.muted(member));
        assert_eq!(party.revision(), 4);
        assert!(party.apply(stranger, &stale, now).is_err());
        assert!(party.apply(leader, &PartyAction::Disband, now).is_err());
        party.apply(member, &PartyAction::Kick { member: other }, now)?;
        assert_eq!(party.roster().members, [leader, member]);
        party.apply(member, &PartyAction::Leave, now)?;
        assert_eq!(party.leader(), leader);
        assert_eq!(party.revision(), 6);
        offer(&mut party, stranger, now)?;
        party.apply(leader, &PartyAction::Disband, now)?;
        assert!(party.members().is_empty() && party.invites().is_empty());
        Ok(())
    }

    #[test]
    fn reconnect_at_the_deadline_cannot_revive_a_seat() -> Result<(), ApiError> {
        let now = Timestamp::now();
        let later = now
            .checked_add(Duration::from_secs(1))
            .ok_or_else(unavailable)?;
        let end = now.checked_add(RECONNECT_GRACE).ok_or_else(unavailable)?;
        let leader = PlayerRef::generate();
        let mut party = Party::new(PartyId::generate(), leader);
        let first = join(&mut party, now)?;
        let next = join(&mut party, now)?;
        party.session(leader, false, now)?;
        party.session(leader, false, later)?;
        assert_eq!(party.next_deadline(), Some(end));
        assert_eq!(party.roster().members, [leader, first, next]);
        let mut early = party.clone();
        early.session(leader, true, later)?;
        assert_eq!(early.next_deadline(), None);
        assert!(!early.expire(end)?);
        assert_eq!(early.leader(), leader);
        assert_eq!(early.revision(), 3);

        party.session(first, false, later)?;
        party.session(leader, true, end)?;
        assert_eq!(party.leader(), next);
        assert_eq!(party.revision(), 4);
        assert_eq!(party.members(), [first, next]);
        assert!(!party.expire(end)?);
        assert!(party.expire(later.checked_add(RECONNECT_GRACE).ok_or_else(unavailable)?)?);
        assert_eq!(party.members(), [next]);
        assert_eq!(party.next_deadline(), None);
        Ok(())
    }

    #[test]
    fn an_invite_is_bound_to_one_generation_recipient_and_deadline() -> Result<(), ApiError> {
        let now = Timestamp::now();
        let leader = PlayerRef::generate();
        let recipient = PlayerRef::generate();
        let mut party = Party::new(PartyId::generate(), leader);
        let accept = offer(&mut party, recipient, now)?;
        let invite = party.invites()[0];
        let revoke = PartyAction::Revoke { invite: invite.id };
        assert!(offer(&mut party, recipient, now).is_err());
        assert!(party.apply(PlayerRef::generate(), &accept, now).is_err());
        assert!(party.apply(recipient, &accept, invite.expires_at).is_err());
        let mut timed = party.clone();
        assert!(timed.expire(invite.expires_at)?);
        assert!(!timed.expire(invite.expires_at)?);
        assert!(timed.invites().is_empty());
        for (a, b) in [(leader, recipient), (recipient, leader)] {
            let mut blocked = party.clone();
            assert!(blocked.block(a, b));
            assert!(!blocked.block(a, b));
            assert!(blocked.apply(recipient, &accept, now).is_err());
        }
        let mut accepted = party.clone();
        accepted.apply(recipient, &accept, now)?;
        assert!(accepted.apply(leader, &revoke, now).is_err());
        assert_eq!(accepted.members(), [leader, recipient]);
        party.apply(leader, &revoke, now)?;
        offer(&mut party, recipient, now)?;
        assert!(party.apply(recipient, &accept, now).is_err());
        party.apply(
            recipient,
            &PartyAction::Decline {
                party: party.id(),
                invite: party.invites()[0].id,
            },
            now,
        )?;
        assert!(party.invites().is_empty());
        assert_eq!(party.revision(), 1);
        Ok(())
    }

    #[test]
    fn competing_offers_never_overfill_the_last_place() -> Result<(), ApiError> {
        let now = Timestamp::now();
        let mut party = Party::new(PartyId::generate(), PlayerRef::generate());
        for _ in 1..MAX_MEMBERS - 1 {
            join(&mut party, now)?;
        }
        let a = PlayerRef::generate();
        let b = PlayerRef::generate();
        let first = (a, offer(&mut party, a, now)?);
        let second = (b, offer(&mut party, b, now)?);
        for (winner, loser) in [(first, second), (second, first)] {
            let mut raced = party.clone();
            raced.apply(winner.0, &winner.1, now)?;
            let full = raced.clone();
            assert!(raced.apply(loser.0, &loser.1, now).is_err());
            assert!(offer(&mut raced, PlayerRef::generate(), now).is_err());
            assert_eq!(raced, full);
            assert_eq!(raced.members().len(), MAX_MEMBERS);
            assert_eq!(raced.members().last(), Some(&winner.0));
        }
        Ok(())
    }
}
