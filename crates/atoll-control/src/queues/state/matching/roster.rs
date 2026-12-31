//! Turn a frozen waiting-room population into whole party units. Selection
//! never takes a seat or a slot. Check membership again before handoff.

use std::collections::{BTreeMap, BTreeSet};

use atoll_routing::{
    matchmaking::{self, Deferred, Entry, Player},
    seats::{Member, PartyRevision, ReservationId},
};
use atoll_store::WriteTx;

use super::super::Ticket;
use super::{Book, Lease, Participant, Round};

impl Round<'_> {
    fn party(&self, tx: &WriteTx, ticket: &Ticket) -> Result<Option<PartyRevision>, Deferred> {
        let subject = ticket.reference.ok_or(Deferred::Party)?;
        let current =
            atoll_social::waiting_party(tx, self.network, subject, ticket.epoch, self.now)
                .map_err(|_| Deferred::Party)?
                .map(|p| PartyRevision {
                    party: p.party,
                    revision: p.revision,
                });
        if current != ticket.party {
            return Err(Deferred::Party);
        }
        Ok(current)
    }

    // One entry per complete party. No player is silently turned into a
    // solo when another member has not arrived or a party revision changed.
    pub(super) fn select(
        &self,
        tx: &WriteTx,
        book: &Book,
        locked: &[ReservationId],
        deferred: &mut BTreeMap<ReservationId, Deferred>,
    ) -> Result<Vec<Participant>, Deferred> {
        let mut units = Vec::new();
        let mut by_ref = BTreeMap::new();
        let mut candidates = BTreeMap::new();
        let frozen: BTreeSet<_> = locked.iter().copied().collect();
        for (&player, ticket) in &book.entries {
            if frozen.contains(&ticket.id)
                && ticket.waiting(self.now)
                && ticket.ready
                && let Some(reference) = ticket.reference
            {
                by_ref.insert(reference, (player, ticket));
                candidates.insert(ticket.id, (player, ticket));
            }
        }
        let mut visited = BTreeSet::new();
        let mut incomplete = false;
        for id in locked {
            let Some(&(_, ticket)) = candidates.get(id) else {
                continue;
            };
            let Ok(party) = self.party(tx, ticket) else {
                incomplete = true;
                continue;
            };
            let mut members = vec![ticket];
            if let Some(party) = party {
                if !visited.insert(party.party) {
                    continue;
                }
                let Ok(current) = atoll_social::reservation_roster(
                    tx,
                    self.network,
                    party.party,
                    party.revision,
                    self.now,
                ) else {
                    incomplete = true;
                    continue;
                };
                let Some(joined) = current
                    .members
                    .iter()
                    .map(|r| {
                        by_ref
                            .get(r)
                            .map(|(_, t)| *t)
                            .filter(|t| t.party == Some(party))
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    incomplete = true;
                    continue;
                };
                members = joined;
            }
            members.sort_by_key(|t| t.sequence);
            let first = members.first().ok_or(Deferred::Party)?;
            units.push(Entry {
                group: self.room.group,
                rules: self.rules,
                sequence: first.sequence,
                age_seconds: first.age(self.now),
                players: members
                    .into_iter()
                    .map(|t| Player {
                        id: t.id,
                        facts: t.facts,
                    })
                    .collect(),
            });
        }
        let minimum = self.room.minimum.min(self.rules.seats());
        let chosen = matchmaking::select_ready(self.room.group, self.rules, &units, minimum)
            .map_err(|d| {
                if d == Deferred::Population && incomplete {
                    Deferred::Party
                } else {
                    d
                }
            })?;
        if incomplete {
            deferred.extend(candidates.keys().map(|&id| (id, Deferred::Party)));
            for entry in &units {
                for player in &entry.players {
                    deferred.remove(&player.id);
                }
            }
        }
        deferred.extend(chosen.deferred);
        chosen
            .teams
            .into_iter()
            .map(|(id, team)| {
                let &(player, t) = candidates.get(&id).ok_or(Deferred::Party)?;
                Ok(Participant {
                    ticket: id,
                    member: Member {
                        player,
                        epoch: t.epoch,
                        reference: t.reference,
                    },
                    party: t.party,
                    team,
                    menu: t.menu,
                })
            })
            .collect()
    }

    pub(super) fn valid(&self, tx: &WriteTx, book: &Book, lease: &Lease) -> bool {
        lease.roster.iter().all(|p| {
            book.entries.get(&p.member.player).is_some_and(|t| {
                t.id == p.ticket
                    && t.ready
                    && t.live_until > self.now
                    && t.epoch == p.member.epoch
                    && self.party(tx, t) == Ok(p.party)
            })
        })
    }
}
