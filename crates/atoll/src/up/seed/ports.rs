//! Pick loopback ports for the bundled server profile. The agent checks
//! availability again on the machine that will actually run the server.

use std::{
    io,
    net::{Ipv4Addr, TcpListener},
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

fn count(capacity: Resources) -> usize {
    let available = capacity.memory_mib.saturating_sub(HEADROOM.memory_mib);
    (available / STEADY_MEMORY_MIB).clamp(4, 32) as usize
}

pub(super) fn local_ports(
    existing: &[PortRange],
    capacity: Resources,
) -> Result<Vec<PortRange>, ApiError> {
    let target = count(capacity);
    let mut listeners = Vec::with_capacity(target);
    // Keep every probe open, even if the OS picks one of the idle ports
    // already recorded by an earlier installation.
    allocate(existing, target, || {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        listeners.push(listener);
        Ok(port)
    })
}

fn allocate(
    existing: &[PortRange],
    target: usize,
    mut probe: impl FnMut() -> io::Result<u16>,
) -> Result<Vec<PortRange>, ApiError> {
    let mut ports = existing.to_vec();
    while ports.len() < target {
        let port = match probe() {
            Ok(port) => port,
            Err(error) if existing.is_empty() && ports.len() >= 2 => {
                tracing::warn!(allocated = ports.len(), requested = target, %error,
                    "Could not reserve more local game ports. Continuing with the ports already found.");
                break;
            }
            // A failed migration keeps the original pair and retries later.
            Err(_) => {
                return Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "Cannot allocate local game ports",
                ));
            }
        };
        if !existing.iter().any(|r| (r.first..=r.last).contains(&port)) {
            ports.push(PortRange {
                first: port,
                last: port,
            });
        }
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
                ports: local_ports(&node.ports, capacity)?,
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
    use super::super::{Authenticator, Principal, json, provision_on, read, widen};
    use super::*;

    #[test]
    fn a_new_installation_can_keep_a_partial_port_pool_after_two_probes() {
        for available in [0, 1, 2, 3, 4] {
            let mut candidates = (24580..24584).take(available);
            let result = allocate(&[], 4, || {
                candidates
                    .next()
                    .ok_or(io::ErrorKind::AddrNotAvailable.into())
            });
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
