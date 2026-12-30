//! Automatic sizing of the one default network and local node in this store.

use atoll_control::{Network, Node, Resources, SetNetworkResources, SetNodeResources};
use atoll_ops::{Context, Registry};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::ApiError;
use serde::{Deserialize, Serialize};
use sysinfo::System;

use super::{HEADROOM, apply, planned};

// Three steady servers, one startup peak and the host reserve.
pub(super) const MINIMUM: Resources = Resources {
    cpu_millis: 3_000,
    memory_mib: 2_816,
};

fn for_machine(threads: usize, memory_bytes: u64, limit: Option<u64>) -> Resources {
    let bytes = memory_bytes.min(limit.unwrap_or(memory_bytes));
    let mib = u128::from(bytes) * 7 / (10 << 20);
    Resources {
        cpu_millis: u32::try_from(threads.saturating_mul(1_000))
            .unwrap_or(u32::MAX)
            .max(MINIMUM.cpu_millis),
        memory_mib: u32::try_from(mib)
            .unwrap_or(u32::MAX)
            .max(MINIMUM.memory_mib),
    }
}

pub(super) fn measure() -> Option<Resources> {
    let threads = std::thread::available_parallelism().ok()?.get();
    let mut system = System::new().ok()?;
    system.refresh_memory();
    let memory = system.total_memory();
    if memory == 0 {
        return None;
    }
    // The service can be in a tighter cgroup than the root of the container.
    #[cfg(target_os = "linux")]
    let limit = {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};
        let pid = Pid::from_u32(std::process::id());
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        system
            .process(pid)
            .and_then(sysinfo::Process::cgroup_limits)
            .or_else(|| system.cgroup_limits())
            .map(|limits| limits.total_memory)
    };
    #[cfg(not(target_os = "linux"))]
    let limit = None;
    Some(for_machine(threads, memory, limit))
}

// There is only one bundled pair per data directory. Record the intended
// change before either audited operation. After a crash we can recognize the
// old pair, the network-only update or the completed pair, even if the next
// boot measures a different machine.
const SIZING: Table<(), Sizing> = Table::new("up.local_resources", 1);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Sizing {
    budget: Resources,
    capacity: Resources,
    target: Resources,
}

impl Sizing {
    const fn settled(target: Resources) -> Self {
        Self {
            budget: target,
            capacity: target,
            target,
        }
    }

    fn matches(self, network: &Network, node: &Node) -> bool {
        network.headroom == HEADROOM
            && node.headroom == HEADROOM
            && ((network.budget == self.budget && node.capacity == self.capacity)
                || (network.budget == self.target
                    && (node.capacity == self.capacity || node.capacity == self.target)))
    }

    fn save(self, store: &Store) -> Result<(), ApiError> {
        store.write(|tx| {
            tx.put(SIZING, &(), &self, None)?;
            Ok(())
        })?;
        Ok(())
    }
}

pub(super) fn remember_first_start(store: &Store, budget: Resources) -> Result<(), ApiError> {
    Sizing::settled(budget).save(store)
}

// Setup finishes before the API, agents or controllers can change either
// resource. The network counts every reservation on this node and more, so
// checking it first keeps both values intact if a shrink would be unsafe.
pub(super) async fn resize(
    registry: &Registry,
    setup: &Context,
    store: &Store,
    network: &Network,
    node: &Node,
    target: Resources,
) -> Result<(), ApiError> {
    const LEGACY: Resources = Resources {
        cpu_millis: 2_500,
        memory_mib: 2_304,
    };
    let saved = store
        .read(|tx| tx.get(SIZING, &()))?
        .map_or(Sizing::settled(LEGACY), |row| row.value);
    if !saved.matches(network, node) || saved == Sizing::settled(target) {
        return Ok(());
    }

    if network.budget != target {
        // A refused shrink must not leave the rejected value marked as ours.
        let operation = "network.resources.set";
        let call = planned(
            registry,
            setup,
            operation,
            SetNetworkResources {
                network_id: network.id,
                budget: target,
                headroom: HEADROOM,
            },
        )
        .await?;
        Sizing {
            budget: network.budget,
            capacity: node.capacity,
            target,
        }
        .save(store)?;
        registry.dispatch(&setup.fresh(), operation, call).await?;
    }
    if node.capacity != target {
        apply::<Node>(
            registry,
            setup,
            "node.resources.set",
            SetNodeResources {
                network_id: network.id,
                node_id: node.id,
                capacity: target,
                headroom: HEADROOM,
            },
        )
        .await?;
    }
    Sizing::settled(target).save(store)
}

#[cfg(test)]
mod tests {
    use super::super::{PortRange, Seed, add_ports, keys, provision, provision_on, read};
    use super::*;
    use atoll_auth::Authenticator;
    use atoll_control::{CreateNetwork, Group, ScaleGroup};
    use atoll_ops::Principal;
    use atoll_types::NetworkId;
    use serde_json::{Value, json};

    const GIB: u64 = 1 << 30;

    #[test]
    fn local_resources_follow_threads_and_the_smaller_memory_limit() {
        for (threads, gib, limit, cpu_millis, memory_mib) in [
            (2, 2, None, 3_000, 2_816),
            (2, 4, None, 3_000, 2_867),
            (4, 8, None, 4_000, 5_734),
            (8, 16, None, 8_000, 11_468),
            (24, 64, None, 24_000, 45_875),
            (8, 16, Some(4), 8_000, 2_867),
            (4, 8, Some(32), 4_000, 5_734),
        ] {
            assert_eq!(
                for_machine(threads, gib * GIB, limit.map(|n| n * GIB)),
                Resources {
                    cpu_millis,
                    memory_mib
                },
            );
        }
    }

    async fn pair(registry: &Registry, seed: &Seed) -> Result<(Network, Node), ApiError> {
        let networks: Vec<Network> =
            read(registry, &seed.context, "network.list", json!({})).await?;
        let nodes: Vec<Node> = read(
            registry,
            &seed.context,
            "node.list",
            json!({"network_id": seed.network_id}),
        )
        .await?;
        Ok((networks[0].clone(), nodes[0].clone()))
    }

    #[tokio::test]
    async fn local_resources_are_stable_across_starts() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry()?;
        let first = provision(data.path(), &store, &auth, &registry).await?;
        let initial = pair(&registry, &first).await?;
        let expected = measure().unwrap_or(MINIMUM);
        assert_eq!((initial.0.budget, initial.1.capacity), (expected, expected));
        assert_eq!(
            (initial.0.headroom, initial.1.headroom),
            (HEADROOM, HEADROOM)
        );
        let versions = || {
            store.read(|tx| {
                const DESIRED: Table<NetworkId, Value> = Table::new("control.desired", 1);
                Ok((
                    tx.get(DESIRED, &first.network_id)?.unwrap().version,
                    tx.get(SIZING, &())?.unwrap().version,
                ))
            })
        };
        let before = versions()?;
        let again = provision(data.path(), &store, &auth, &registry).await?;
        assert_eq!(pair(&registry, &again).await?, initial);
        assert_eq!(versions()?, before);
        Ok(())
    }

    #[tokio::test]
    async fn local_resources_follow_only_automatic_defaults() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry()?;
        let start =
            async |budget| provision_on(data.path(), &store, &auth, &registry, Some(budget)).await;
        let old = Resources {
            cpu_millis: 2_500,
            memory_mib: 2_304,
        };
        let large = for_machine(8, 16 * GIB, None);
        let seed = start(old).await?;
        store.write(|tx| {
            tx.delete(SIZING, &(), None)?;
            Ok(())
        })?;
        let upgraded = start(large).await?;
        let (network, node) = pair(&registry, &upgraded).await?;
        assert_eq!((network.budget, node.capacity), (large, large));
        let smaller = start(MINIMUM).await?;
        let (network, node) = pair(&registry, &smaller).await?;
        assert_eq!((network.budget, node.capacity), (MINIMUM, MINIMUM));

        let setup = auth.context(Principal::new("operator", ["network.write"]));
        // Even a change to headroom alone makes this pair operator-managed.
        let custom = Resources {
            cpu_millis: 600,
            ..HEADROOM
        };
        apply::<Node>(
            &registry,
            &setup,
            "node.resources.set",
            SetNodeResources {
                network_id: seed.network_id,
                node_id: seed.node_id,
                capacity: MINIMUM,
                headroom: custom,
            },
        )
        .await?;
        let manual = pair(&registry, &seed).await?;
        start(large).await?;
        assert_eq!(pair(&registry, &seed).await?, manual);
        // Returning both totals to the legacy values after migration is
        // also an operator choice, even with the original headroom.
        apply::<Node>(
            &registry,
            &setup,
            "node.resources.set",
            SetNodeResources {
                network_id: seed.network_id,
                node_id: seed.node_id,
                capacity: old,
                headroom: HEADROOM,
            },
        )
        .await?;
        apply::<Network>(
            &registry,
            &setup,
            "network.resources.set",
            SetNetworkResources {
                network_id: seed.network_id,
                budget: old,
                headroom: HEADROOM,
            },
        )
        .await?;
        let manual = pair(&registry, &seed).await?;
        start(large).await?;
        assert_eq!(pair(&registry, &seed).await?, manual);
        Ok(())
    }

    #[tokio::test]
    async fn sizing_failure_precedes_network_creation() -> anyhow::Result<()> {
        const NEWER: Table<(), Sizing> = Table::new("up.local_resources", 2);
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        store.write(|tx| {
            tx.put(NEWER, &(), &Sizing::settled(MINIMUM), None)?;
            Ok(())
        })?;
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry()?;
        let result = provision_on(data.path(), &store, &auth, &registry, Some(MINIMUM)).await;
        assert!(result.is_err());
        let setup = auth.context(Principal::new("local-setup", ["network.read"]));
        let networks: Vec<Network> = read(&registry, &setup, "network.list", json!({})).await?;
        assert!(networks.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn local_resources_resume_before_node_registration() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry()?;
        let setup = auth.context(Principal::new("local-setup", ["network.write"]));
        keys(&data.path().join("node"), true)?;
        remember_first_start(&store, MINIMUM)?;
        apply::<Network>(
            &registry,
            &setup,
            "network.create",
            CreateNetwork {
                name: "default".into(),
                budget: MINIMUM,
                headroom: HEADROOM,
            },
        )
        .await?;

        let target = for_machine(8, 16 * GIB, None);
        let seed = provision_on(data.path(), &store, &auth, &registry, Some(target)).await?;
        let (network, node) = pair(&registry, &seed).await?;
        assert_eq!((network.budget, node.capacity), (target, target));
        Ok(())
    }

    #[tokio::test]
    async fn local_resources_resume_after_only_the_network_changed() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry()?;
        let start = async |measurement| {
            provision_on(data.path(), &store, &auth, &registry, measurement).await
        };
        let first = start(Some(MINIMUM)).await?;
        let setup = auth.context(Principal::new("local-setup", ["network.write"]));
        let target = for_machine(8, 16 * GIB, None);
        Sizing {
            budget: MINIMUM,
            capacity: MINIMUM,
            target,
        }
        .save(&store)?;
        apply::<Network>(
            &registry,
            &setup,
            "network.resources.set",
            SetNetworkResources {
                network_id: first.network_id,
                budget: target,
                headroom: HEADROOM,
            },
        )
        .await?;
        // A failed probe must not lower a previously measured budget.
        let unchanged = start(None).await?;
        let (network, node) = pair(&registry, &unchanged).await?;
        assert_eq!((network.budget, node.capacity), (target, MINIMUM));
        let recovered = start(Some(target)).await?;
        let (network, node) = pair(&registry, &recovered).await?;
        assert_eq!((network.budget, node.capacity), (target, target));
        Ok(())
    }

    #[tokio::test]
    async fn local_resources_preserve_existing_reservations() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let auth = Authenticator::new(store.clone());
        let registry = atoll_auth::registry()?;
        let start =
            async |budget| provision_on(data.path(), &store, &auth, &registry, Some(budget)).await;
        let large = for_machine(8, 16 * GIB, None);
        let first = start(large).await?;
        add_ports(
            &registry,
            &auth,
            &first,
            PortRange {
                first: 24_580,
                last: 24_583,
            },
        )
        .await?;
        let scale = ScaleGroup {
            network_id: first.network_id,
            group_id: first.group_id,
            replicas: 3,
            expires_at: None,
        };
        apply::<Group>(&registry, &first.context, "group.scale", scale).await?;
        let before = pair(&registry, &first).await?;
        // Three unconfirmed starts alone hold 3000/3072, before headroom.
        let again = start(MINIMUM).await?;
        assert_eq!(pair(&registry, &again).await?, before);
        let saved = store.read(|tx| tx.get(SIZING, &()))?.unwrap();
        assert_eq!(saved.value.target, large);
        Ok(())
    }
}
