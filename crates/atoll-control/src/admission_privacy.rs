//! Privacy callbacks for durable admission and matchmaking. Capacity that
//! might still be in use cannot be released by a privacy job.

use atoll_routing::seats::{Ledger, Status};
use atoll_store::{ReadTransaction, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, PlayerId, Timestamp};
use serde_json::{Value, json};

use crate::{admission, queues};

/// Network-scoped queue tickets, rosters and named seat charges.
pub const TABLES: &[&str] = &[admission::LEDGER.name, queues::BOOK.name];

/// Include expired claims, detached tickets and rosters pending cleanup.
pub fn discover(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
) -> Result<bool, ApiError> {
    Ok(admission::load(tx, network)?.contains_player(player)
        || queues::load(tx, network)?.contains_player(player))
}

/// Select only active records of this player. Keep internal routing, party
/// identities, session epochs and handoff credentials out of exports.
pub fn export(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
    now: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let mut rows = queues::load(tx, network)?.player_activity(player, now);
    for (claim, status) in admission::load(tx, network)?.claims(now) {
        if claim.member.player == player {
            rows.push(json!({"activity":"seat","status":status,"role":claim.role}));
        }
    }
    Ok(rows)
}

fn check(ledger: &Ledger, player: PlayerId, now: Timestamp) -> Result<(), ApiError> {
    if ledger.claims(now).any(|(claim, status)| {
        claim.member.player == player
            && matches!(
                status,
                Status::Occupied | Status::Uncertain | Status::Redeemed
            )
    }) {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Disconnect the player and reconcile pending arrivals before erasure",
        ));
    }
    Ok(())
}

/// Check before planning and recheck in the erasure writer. Uncertain
/// arrivals need positive proof of departure, even after the hold expires.
pub fn erasable(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
    now: Timestamp,
) -> Result<(), ApiError> {
    check(&admission::load(tx, network)?, player, now)
}

/// Cancel unredeemed reservations, reconnect grants and queue membership.
/// The idempotency digest of an allocation contains no player fields.
pub fn erase(
    tx: &mut WriteTx,
    network: NetworkId,
    player: PlayerId,
    now: Timestamp,
) -> Result<(), ApiError> {
    let mut ledger = admission::load(tx, network)?;
    check(&ledger, player, now)?;
    if ledger.contains_player(player) {
        ledger.expire(now);
        let claims: Vec<_> = ledger
            .claims(now)
            .filter(|(claim, _)| claim.member.player == player)
            .map(|(claim, _)| claim.clone())
            .collect();
        for claim in claims {
            ledger
                .release(&claim, now)
                .map_err(|_| crate::conflict("Reconcile pending arrivals before erasure"))?;
        }
        tx.put(admission::LEDGER, &network, &ledger, None)?;
    }
    let mut book = queues::load(tx, network)?;
    if book.prune_players(Some(player), now) {
        queues::save(tx, network, &book)?;
    }
    Ok(())
}

#[derive(Default)]
struct Due {
    seats: Vec<NetworkId>,
    queues: Vec<NetworkId>,
}

impl Due {
    fn len(&self) -> usize {
        self.seats.len() + self.queues.len()
    }
}

fn due(tx: &impl ReadTransaction, now: Timestamp) -> atoll_store::Result<Due> {
    let mut due = Due::default();
    tx.visit(admission::LEDGER, |network, row| {
        if row.value.has_expired(now) {
            due.seats.push(network);
        }
        Ok(())
    })?;
    tx.visit(queues::BOOK, |network, mut row| {
        if row.value.prune_players(None, now) {
            due.queues.push(network);
        }
        Ok(())
    })?;
    Ok(due)
}

/// Count network rows with expired admission state, even on quiet networks.
pub fn expired(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Ok(due(tx, now)?.len())
}

/// Apply existing authority deadlines without advancing matchmaking.
pub fn retain(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
    let due = due(tx, now)?;
    let count = due.len();
    for network in due.seats {
        let mut ledger = admission::load(tx, network)?;
        ledger.expire(now);
        tx.put(admission::LEDGER, &network, &ledger, None)?;
    }
    for network in due.queues {
        let mut book = queues::load(tx, network)?;
        book.prune_players(None, now);
        queues::save(tx, network, &book)?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_routing::{
        CompiledPolicy, Replica, RouteRequest,
        matchmaking::Facts,
        seats::{Allocation, Claim, Limits, Member},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::players::{PlayerRef, SessionEpoch};

    use super::*;

    fn member(id: u128) -> Member {
        Member {
            player: PlayerId(uuid::Uuid::from_u128(id)),
            epoch: SessionEpoch::generate(),
            reference: Some(PlayerRef::generate()),
        }
    }

    fn reserve(ledger: &mut Ledger, member: Member, now: Timestamp) -> Claim {
        let replica = Replica {
            replica: "private-replica".into(),
            group: "hub".into(),
            generation: 1,
            ready: true,
            capacity: 8,
            connections: Some(0),
            ..Replica::default()
        };
        ledger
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
            )
            .unwrap()
            .remove(0)
    }

    #[test]
    fn only_a_players_own_live_state_is_exported_and_removed() -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let here = NetworkId::generate();
        let other_network = NetworkId::generate();
        let now = Timestamp::now();
        let (one, two) = (member(1), member(2));
        let mut book = queues::Book::default();
        let mut ledger = Ledger::default();
        for player in [one, two] {
            book.join(&queues::QueuePolicy::default(), now, player, "hub", &[])
                .unwrap();
            book.bind(
                player.player,
                None,
                Facts {
                    rating: Some(if player == one { 400 } else { 999 }),
                    ..Facts::default()
                },
            );
            reserve(&mut ledger, player, now);
        }
        store.write(|tx| {
            for network in [here, other_network] {
                queues::save(tx, network, &book)?;
                tx.put(admission::LEDGER, &network, &ledger, None)?;
            }
            Ok(())
        })?;
        store.write(|tx| {
            assert!(discover(tx, here, one.player)?);
            let rows = export(tx, here, one.player, now)?;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["rating"], 400);
            assert_eq!(rows[1]["status"], "held");
            let text = json!(rows).to_string();
            for hidden in [
                "private-replica",
                "epoch",
                "reference",
                "reservation",
                &two.player.to_string(),
            ] {
                assert!(!text.contains(hidden));
            }
            erase(tx, here, one.player, now)?;
            assert!(!discover(tx, here, one.player)?);
            assert!(discover(tx, here, two.player)?);
            assert!(discover(tx, other_network, one.player)?);

            let end = now.checked_add(Duration::from_secs(60)).unwrap();
            assert!(export(tx, here, two.player, end)?.is_empty());
            assert_eq!(expired(tx, end)?, 4);
            assert_eq!(retain(tx, end)?, 4);
            assert_eq!(retain(tx, end)?, 0);
            assert!(!discover(tx, here, two.player)?);
            assert!(!discover(tx, other_network, one.player)?);
            Ok(())
        })
    }

    #[test]
    fn unproven_departure_keeps_capacity_charged_until_reconciled() -> atoll_store::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path())?;
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let one = member(1);
        let mut ledger = Ledger::default();
        let claim = reserve(&mut ledger, one, now);
        ledger.redeem(&claim, now).unwrap();
        ledger.uncertain(&claim, now).unwrap();
        let later = claim.expires_at;
        store.write(|tx| {
            tx.put(admission::LEDGER, &network, &ledger, None)?;
            assert_eq!(
                erasable(tx, network, one.player, later).unwrap_err().code,
                ErrorCode::Conflict
            );
            assert_eq!(
                erase(tx, network, one.player, later).unwrap_err().code,
                ErrorCode::Conflict
            );
            assert_eq!(retain(tx, later)?, 0);
            assert_eq!(
                admission::load(tx, network)?.status(&claim, later),
                Status::Uncertain
            );
            ledger.reconcile(&claim, None, later).unwrap();
            tx.put(admission::LEDGER, &network, &ledger, None)?;
            erase(tx, network, one.player, later)?;
            assert!(!discover(tx, network, one.player)?);
            Ok(())
        })
    }
}
