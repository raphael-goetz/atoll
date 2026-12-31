//! Queue tickets and frozen rosters share one network writer. Clearing a
//! roster must still leave the coordinator enough state to close its slot.

use std::collections::BTreeSet;

use atoll_types::{PlayerId, Timestamp};
use serde_json::{Value, json};

use super::{Book, MatchPhase};

impl Book {
    pub(crate) fn contains_player(&self, player: PlayerId) -> bool {
        self.entries.contains_key(&player)
            || self
                .leases
                .values()
                .any(|lease| lease.roster.iter().any(|p| p.member.player == player))
    }

    pub(crate) fn player_activity(&self, player: PlayerId, now: Timestamp) -> Vec<Value> {
        let mut rows = Vec::new();
        if let Some(ticket) = self.entries.get(&player).filter(|t| t.expires > now) {
            rows.push(json!({
                "activity":"queue", "arrived":ticket.arrived, "expires":ticket.expires,
                "rank":ticket.rank(now), "team":ticket.facts.team,
                "rating":ticket.facts.rating, "latency_ms":ticket.facts.latency_ms,
            }));
        }
        for lease in self.leases.values() {
            if lease.view.deadline > now
                && lease.view.phase != MatchPhase::Closing
                && let Some(participant) = lease.roster.iter().find(|p| p.member.player == player)
            {
                rows.push(json!({
                    "activity":"match", "phase":lease.view.phase, "team":participant.team,
                    "expires":lease.view.deadline,
                }));
            }
        }
        rows
    }

    /// Erase one player's state, or sweep expired tickets and retired rosters.
    /// No new countdown or seat can be created by a privacy operation.
    pub(crate) fn prune_players(&mut self, player: Option<PlayerId>, now: Timestamp) -> bool {
        let mut removed = BTreeSet::new();
        self.entries.retain(|id, ticket| {
            if player.map_or(ticket.expires <= now, |player| player == *id) {
                removed.insert(ticket.id);
                return false;
            }
            true
        });
        let mut changed = !removed.is_empty();
        for lease in self.leases.values_mut() {
            let before = lease.roster.len();
            let retired = lease.view.deadline <= now || lease.view.phase == MatchPhase::Closing;
            lease.roster.retain(|p| {
                if player.map_or(retired, |id| id == p.member.player) {
                    removed.insert(p.ticket);
                    return false;
                }
                true
            });
            if lease.roster.len() != before {
                changed = true;
                lease.view.players = lease.roster.len() as u32;
                // Do not admit a partial party. The next coordinator tick
                // aborts incomplete transfers and releases sibling holds.
                if matches!(
                    lease.view.phase,
                    MatchPhase::Preparing | MatchPhase::Transferring | MatchPhase::Starting
                ) {
                    lease.view.deadline = lease.view.deadline.min(now);
                }
            }
        }
        if changed {
            self.ranked = None;
            for room in self.rooms.values_mut() {
                if room.locked.iter().any(|ticket| removed.contains(ticket)) {
                    *room = Default::default();
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_routing::seats::{Member, ReservationId};
    use atoll_types::{
        GroupId, InstanceId,
        players::{PlayerRef, SessionEpoch},
    };

    use super::super::{Lease, MatchView, Participant};
    use super::*;
    use crate::queues::QueuePolicy;

    #[test]
    fn removing_one_member_fences_an_incomplete_transfer_but_keeps_slot_cleanup() {
        let now = Timestamp::now();
        let mut book = Book::default();
        let mut roster = Vec::new();
        for raw in [1, 2] {
            let member = Member {
                player: PlayerId(uuid::Uuid::from_u128(raw)),
                epoch: SessionEpoch::generate(),
                reference: Some(PlayerRef::generate()),
            };
            book.join(&QueuePolicy::default(), now, member, "hub", &[])
                .unwrap();
            roster.push(Participant {
                ticket: book.entries[&member.player].id,
                member,
                party: None,
                team: 1,
                menu: false,
            });
        }
        let players = [roster[0].member.player, roster[1].member.player];
        let id = ReservationId::generate();
        let view = MatchView {
            id,
            group: GroupId::generate(),
            instance: InstanceId::generate(),
            generation: 1,
            slot: Some(7),
            phase: MatchPhase::Transferring,
            deadline: now.checked_add(Duration::from_secs(10)).unwrap(),
            players: 2,
            reason: None,
        };
        book.leases.insert(
            id,
            Lease {
                view,
                revision: 1,
                map: "arena".into(),
                existing_slots: Default::default(),
                sequence: Some(3),
                roster,
                game: None,
                game_sequence: None,
                finished: false,
            },
        );
        assert_eq!(book.player_activity(players[0], now).len(), 2);
        assert!(book.prune_players(Some(players[0]), now));
        assert!(!book.contains_player(players[0]));
        assert_eq!(book.leases[&id].view.deadline, now);
        assert_eq!(book.leases[&id].view.slot, Some(7));
        assert_eq!(book.leases[&id].roster.len(), 1);
        assert!(book.prune_players(None, now));
        assert!(book.leases[&id].roster.is_empty());
        assert_eq!(book.player_activity(players[1], now).len(), 1);
    }
}
