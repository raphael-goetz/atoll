//! Confirmed client or edge losses for rollout health gates. Switches and
//! known departures release their claims through a different path.

use atoll_routing::Target;
use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{InstanceId, NetworkId};
use serde::{Deserialize, Serialize};

// Keep one counter per logical instance, independent of reconnect expiry.
#[derive(Serialize, Deserialize)]
struct Losses {
    generation: u64,
    count: u32,
}

const LOSSES: Table<(NetworkId, InstanceId), Losses> = Table::new("control.seat_losses", 1);

pub(super) fn record(
    tx: &mut WriteTx,
    network: NetworkId,
    target: &Target,
) -> atoll_store::Result<()> {
    let Ok(instance) = target.replica.parse::<InstanceId>() else {
        // Only managed assignments can participate in a rollout.
        return Ok(());
    };
    let key = (network, instance);
    let generation = target.generation;
    let count = match tx.get(LOSSES, &key)?.map(|row| row.value) {
        // A delayed retirement from an older socket cannot reset a newer counter.
        Some(old) if old.generation > generation => return Ok(()),
        Some(old) if old.generation == generation => old.count.saturating_add(1),
        _ => 1,
    };
    tx.put(LOSSES, &key, &Losses { generation, count }, None)?;
    Ok(())
}

pub(crate) fn disconnects(
    tx: &impl ReadTransaction,
    network: NetworkId,
    instance: InstanceId,
    generation: u64,
) -> atoll_store::Result<u32> {
    Ok(tx
        .get(LOSSES, &(network, instance))?
        .filter(|row| row.value.generation == generation)
        .map_or(0, |row| row.value.count))
}

#[cfg(test)]
mod tests {
    use atoll_routing::{
        CompiledPolicy, Replica, RouteRequest,
        seats::{Allocation, Limits, Member},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{OperationId, players::SessionEpoch};

    use super::*;
    use crate::admission::Authority;

    #[test]
    fn only_first_losses_of_confirmed_seats_count_for_their_generation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let instance = InstanceId::generate();
        let authority = Authority::managed(store.clone(), network);
        let count = |generation| {
            store
                .read(|tx| disconnects(tx, network, instance, generation))
                .unwrap()
        };
        let seat = |generation, confirm| {
            let replica = Replica {
                replica: instance.to_string(),
                generation,
                group: "hub".into(),
                ready: true,
                capacity: 16,
                connections: Some(0),
                ..Replica::default()
            };
            let raw: u128 = OperationId::generate().into_ulid().into();
            let member = Member {
                player: format!("{raw:032x}").parse().unwrap(),
                epoch: SessionEpoch::generate(),
                reference: None,
            };
            authority
                .write(|ledger, _, now| {
                    let claim = ledger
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
                        )?
                        .remove(0);
                    if confirm {
                        ledger.redeem(&claim, now)?;
                        ledger.confirm(&claim, member.epoch, now)?;
                    }
                    Ok(claim)
                })
                .unwrap()
        };
        authority.release(&seat(1, true)).unwrap();
        authority.edge_lost(&seat(1, false)).unwrap();
        assert_eq!(count(1), 0);

        let first = seat(1, true);
        authority.edge_lost(&first).unwrap();
        authority.edge_lost(&first).unwrap();
        assert_eq!(count(1), 1);
        authority.edge_lost(&seat(1, true)).unwrap();
        assert_eq!((count(1), count(2)), (2, 0));

        let delayed = seat(1, true);
        authority.edge_lost(&seat(2, true)).unwrap();
        authority.edge_lost(&delayed).unwrap();
        assert_eq!((count(1), count(2)), (0, 1));
    }
}
