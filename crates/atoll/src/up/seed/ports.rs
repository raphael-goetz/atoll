//! Pick loopback ports for the bundled server profile. The agent checks
//! availability again on the machine that will actually run the server.

use std::{
    net::{Ipv4Addr, TcpListener},
    ops::Range,
};

use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::NodeId;

use super::{
    ApiError, Context, ErrorCode, HEADROOM, NetworkId, Node, PortRange, Registry, Resources,
    STEADY_MEMORY_MIB, SetNodePorts, apply,
};

// Once the old pool has been checked, even two individual ports are an
// operator choice. Only a failed upgrade should try again on the next boot.
const CHECKED: Table<NodeId, ()> = Table::new("up.local_ports", 1);

/// Where new networks find their ports. Systems hand out the ones above for
/// connections, Linux from 32768 and macOS from 49152. Any program, also our
/// own proxy, could hold such a port just when a server needs it. Kubernetes
/// uses the ones from 30000.
const POOL: Range<u16> = 26_000..30_000;

fn count(capacity: Resources) -> usize {
    let available = capacity.memory_mib.saturating_sub(HEADROOM.memory_mib);
    (available / STEADY_MEMORY_MIB).clamp(4, 32) as usize
}

/// The whole pool, from a place that belongs to this network. Installations
/// on one machine cannot see which ports the others keep for servers that
/// are off, so they should not all begin with the same ones.
fn places(network: NetworkId) -> impl Iterator<Item = u16> {
    let length = u128::from(POOL.end - POOL.start);
    let start = POOL.start + (network.into_ulid().random() % length) as u16;
    (start..POOL.end).chain(POOL.start..start)
}

pub(super) fn local_ports(
    network: NetworkId,
    existing: &[PortRange],
    capacity: Resources,
) -> Result<Vec<PortRange>, ApiError> {
    let free = |port: &u16| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok();
    allocate(existing, count(capacity), places(network).filter(free))
}

fn allocate(
    existing: &[PortRange],
    target: usize,
    free: impl Iterator<Item = u16>,
) -> Result<Vec<PortRange>, ApiError> {
    let mut ports = existing.to_vec();
    let known = |port: &u16| existing.iter().any(|r| (r.first..=r.last).contains(port));
    let more = target.saturating_sub(ports.len());
    let fresh = free.filter(|port| !known(port)).take(more);
    ports.extend(fresh.map(|port| PortRange {
        first: port,
        last: port,
    }));
    if ports.len() < target {
        // A failed migration keeps the original pair and retries later.
        if !existing.is_empty() || ports.len() < 2 {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "Cannot allocate local game ports",
            ));
        }
        tracing::warn!(
            allocated = ports.len(),
            requested = target,
            "Could not reserve more local game ports. Continuing with the ports already found."
        );
    }
    Ok(ports)
}

pub(super) async fn upgrade(
    registry: &Registry,
    setup: &Context,
    store: &Store,
    network_id: NetworkId,
    node: &Node,
    capacity: Resources,
) -> Result<(), ApiError> {
    if store.read(|tx| tx.get(CHECKED, &node.id))?.is_some() {
        return Ok(());
    }
    // Earlier starts reserved two individual ports. A range or any extra
    // port already reflects an operator's choice, including --game-ports.
    if node.ports.len() == 2 && node.ports.iter().all(|r| r.first == r.last) {
        apply::<Node>(
            registry,
            setup,
            "node.ports.set",
            SetNodePorts {
                network_id,
                node_id: node.id,
                ports: local_ports(network_id, &node.ports, capacity)?,
            },
        )
        .await?;
    }
    store.write(|tx| {
        tx.put(CHECKED, &node.id, &(), None)?;
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::{Authenticator, Principal, json, provision_on, read, widen};
    use super::*;

    #[test]
    fn a_new_installation_can_keep_a_partial_port_pool_after_two_probes() {
        for available in [0, 1, 2, 3, 4] {
            let result = allocate(&[], 4, (24580..24584).take(available));
            if available < 2 {
                assert_eq!(result.unwrap_err().code, ErrorCode::Unavailable);
            } else {
                let ports = result.unwrap();
                assert_eq!(ports.len(), available);
                assert_eq!(ports[0].first, 24580);
                assert_eq!(ports[1].first, 24581);
            }
        }
    }

    #[test]
    fn loopback_ports_follow_steady_memory_within_bounds() -> anyhow::Result<()> {
        for (memory_mib, expected) in [(0, 4), (2_816, 5), (5_375, 9), (65_536, 32)] {
            let mut ports = local_ports(
                NetworkId::generate(),
                &[],
                Resources {
                    cpu_millis: 3_000,
                    memory_mib,
                },
            )?;
            ports.sort_by_key(|r| r.first);
            ports.dedup();
            assert_eq!(ports.len(), expected);
            assert!(ports.iter().all(|r| r.first > 0 && r.first == r.last));
        }
        Ok(())
    }

    #[test]
    fn a_new_network_keeps_free_ports_that_no_system_hands_out() -> anyhow::Result<()> {
        let start = |network| places(network).next();
        let starts: HashSet<_> = (0..20).map(|_| start(NetworkId::generate())).collect();
        assert!(starts.len() > 1, "installations begin at different places");

        let network = NetworkId::generate();
        let all: HashSet<_> = places(network).collect();
        assert_eq!(all, POOL.collect::<HashSet<_>>());
        // If another program has these already, they are taken as well.
        let taken: Vec<_> = places(network).take(3).collect();
        let hold = |port: &u16| TcpListener::bind((Ipv4Addr::LOCALHOST, *port));
        let _held: Vec<_> = taken.iter().map(hold).collect();
        let capacity = Resources {
            cpu_millis: 3_000,
            memory_mib: 0,
        };
        // An installation from before keeps what the system gave it.
        let old = |port| PortRange {
            first: port,
            last: port,
        };
        for existing in [vec![], vec![old(50_123), old(50_124)]] {
            let ports = local_ports(network, &existing, capacity)?;
            let (kept, new) = ports.split_at(existing.len());
            assert_eq!((kept, ports.len()), (existing.as_slice(), 4));
            let free = |port| POOL.contains(&port) && !taken.contains(&port);
            assert!(new.iter().all(|r| r.first == r.last && free(r.first)));
        }
        Ok(())
    }

    #[tokio::test]
    async fn only_the_original_pair_of_local_ports_grows_on_restart() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let registry = atoll_auth::registry()?;
        let auth = Authenticator::new(store.clone());
        let setup = auth.context(Principal::new(
            "local-setup",
            ["network.read", "network.write"],
        ));
        let capacity = Resources {
            cpu_millis: 4_000,
            memory_mib: 5_734,
        };
        let start = || provision_on(data.path(), &store, &auth, &registry, Some(capacity));
        let first = start().await?;
        let network_id = first.network_id;
        let node = async || {
            let nodes: Vec<Node> = read(
                &registry,
                &setup,
                "node.list",
                json!({ "network_id": network_id }),
            )
            .await?;
            Ok::<_, ApiError>(nodes[0].clone())
        };
        let fresh = node().await?;
        assert_eq!(fresh.ports.len(), count(fresh.capacity));
        // The lobby holds the first port. Preserve both, even if one is idle.
        let pair = fresh.ports[..2].to_vec();
        let set = async |ports| {
            apply::<Node>(
                &registry,
                &setup,
                "node.ports.set",
                SetNodePorts {
                    network_id,
                    node_id: fresh.id,
                    ports,
                },
            )
            .await
        };
        let legacy = set(pair.clone()).await?;
        // Simulate an installation from before up recorded the migration.
        let forget = || {
            store.write(|tx| {
                tx.delete(CHECKED, &fresh.id, None)?;
                Ok(())
            })
        };
        forget()?;
        // The supervisor has no write grant. A refused upgrade leaves the
        // original pair available until setup can try again.
        assert!(
            upgrade(
                &registry,
                &first.context,
                &store,
                network_id,
                &legacy,
                capacity,
            )
            .await
            .is_err()
        );
        assert_eq!(node().await?, legacy);
        start().await?;
        let expanded = node().await?;
        assert_eq!(expanded.ports.len(), fresh.ports.len());
        assert!(pair.iter().all(|r| expanded.ports.contains(r)));
        start().await?;
        assert_eq!(node().await?, expanded);

        // An operator can subsequently choose just two ports.
        set(pair.clone()).await?;
        start().await?;
        assert_eq!(node().await?, legacy);

        let custom = set(widen(
            &pair,
            PortRange {
                first: 24_580,
                last: 24_599,
            },
        ))
        .await?;
        forget()?;
        start().await?;
        assert_eq!(node().await?, custom);
        Ok(())
    }
}
