//! First-run defaults. Each named resource is created through its normal
//! operation, so a partially completed installation can resume on the next run.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use atoll_auth::Authenticator;
use atoll_control::{
    Capacity, CreateEnvironment, CreateGroup, CreateNetwork, CreateTemplate, Environment, Group,
    GroupKind, JAVA_PROTOCOL, Manifest, Network, Node, Policy, PortRange, PublishTemplate,
    RegisterNode, ResourceProfile, Resources, Revision, SetContentPolicy, SetNodePorts, Template,
    WorldPolicy,
};
use atoll_ops::{Call, Context, Mode, Plan, Principal, Registry};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, NodeId, TokenId};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

mod ports;
mod resources;

pub(super) const ENVIRONMENT: &str = "dev";
const LOBBY: &str = "lobby";
const DEV: &str = "dev";
/// Lobbies that `atoll up` has set to follow published content once. From
/// then on the policy belongs to the operator, also when they clear it.
const FOLLOWED: Table<GroupId, ()> = Table::new("up.followed_lobbies", 1);
const STEADY_MEMORY_MIB: u32 = 512;
const HEADROOM: Resources = Resources {
    cpu_millis: 500,
    memory_mib: 256,
};
const CONFIG: &[u8] = br#"[server]
world = "flat"
view_distance = 3
simulation_distance = 2
april_fools = false

[server.forwarding]
secret_file = "forwarding.secret"
trusted_proxies = ["localhost"]
"#;

pub(super) struct Seed {
    pub(super) network_id: NetworkId,
    pub(super) group_id: GroupId,
    pub(super) node_id: NodeId,
    pub(super) node_dir: PathBuf,
    pub(super) proxy_dir: PathBuf,
    pub(super) node_token: String,
    pub(super) forwarding: String,
    pub(super) address_key: [u8; 32],
    pub(super) appeal_key: [u8; 32],
    pub(super) owner_exists: bool,
    pub(super) context: Context,
    pub(super) capacity: u32,
}

fn file_error(_: io::Error) -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "Cannot prepare private local service files",
    )
}

fn conflicting_installation() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Local keys or settings do not match the default network",
    )
}

fn private_directory(path: &Path) -> Result<(), ApiError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path).map_err(file_error)?;
    let metadata = path.symlink_metadata().map_err(file_error)?;
    if !metadata.is_dir() {
        return Err(conflicting_installation());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Local service subdirectories must be private (mode 0700)",
            ));
        }
    }
    Ok(())
}

// Files become visible only after a complete, synced write. Do not silently
// replace either an existing credential or an operator-edited node policy.
fn publish(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(dir.join(name))?;
    File::open(dir)?.sync_all()
}

fn keys(dir: &Path, new_network: bool) -> Result<([u8; 32], String), ApiError> {
    keys_with_sync(dir, new_network, |p| File::open(p)?.sync_all())
}

fn keys_with_sync(
    dir: &Path,
    new_network: bool,
    mut sync: impl FnMut(&Path) -> io::Result<()>,
) -> Result<([u8; 32], String), ApiError> {
    private_directory(dir)?;
    let path = dir.join("identity.key");
    let key = if path.try_exists().map_err(file_error)? {
        fs::read(&path)
            .map_err(file_error)?
            .try_into()
            .map_err(|_| conflicting_installation())?
    } else {
        if !new_network {
            return Err(conflicting_installation());
        }
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Secure randomness unavailable"))?;
        publish(dir, "identity.key", &bytes).map_err(file_error)?;
        bytes
    };
    // The child receives only the forwarding key. Knowledge of that key
    // cannot be used to authenticate as the node or an operator.
    let forwarding = blake3::keyed_hash(&key, b"atoll local forwarding v1")
        .to_hex()
        .to_string();
    let path = dir.join("forwarding.secret");
    if !path.try_exists().map_err(file_error)? {
        publish(dir, "forwarding.secret", forwarding.as_bytes()).map_err(file_error)?;
    } else if fs::read(path).map_err(file_error)? != forwarding.as_bytes() {
        return Err(conflicting_installation());
    }
    if new_network {
        // Also retry a sync that failed after a previous publication.
        sync(dir).map_err(file_error)?;
        let parent = dir.parent().ok_or_else(conflicting_installation)?;
        sync(parent).map_err(file_error)?;
    }
    Ok((key, forwarding))
}

fn node_config(dir: &Path, network: NetworkId, node: NodeId) -> Result<(), ApiError> {
    let path = dir.join("node.toml");
    if path.try_exists().map_err(file_error)? {
        let config: atoll_node::Config =
            toml::from_str(&fs::read_to_string(path).map_err(file_error)?)
                .map_err(|_| conflicting_installation())?;
        if config.network_id != network
            || config.node_id != node
            || config.environment != ENVIRONMENT
        {
            return Err(conflicting_installation());
        }
    } else {
        let config = format!(
            "network_id = '{network}'\nnode_id = '{node}'\nenvironment = '{ENVIRONMENT}'\n\n[supervision]\ngrace_ms = 5000\n"
        );
        publish(dir, "node.toml", config.as_bytes()).map_err(file_error)?;
    }
    Ok(())
}

fn encoding_error(_: serde_json::Error) -> ApiError {
    ApiError::new(ErrorCode::Internal, "Incompatible control operation data")
}

pub(super) async fn read<T: DeserializeOwned>(
    registry: &Registry,
    context: &Context,
    operation: &str,
    input: Value,
) -> Result<T, ApiError> {
    let call = Call {
        input,
        ..Call::default()
    };
    let output = registry.dispatch(&context.fresh(), operation, call).await?;
    serde_json::from_value(output).map_err(encoding_error)
}

async fn planned(
    registry: &Registry,
    context: &Context,
    operation: &str,
    input: impl Serialize,
) -> Result<Call, ApiError> {
    let mut call = Call {
        input: serde_json::to_value(input).map_err(encoding_error)?,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&context.fresh(), operation, call.clone())
            .await?,
    )
    .map_err(encoding_error)?;
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    Ok(call)
}

pub(super) async fn apply<T: DeserializeOwned>(
    registry: &Registry,
    context: &Context,
    operation: &str,
    input: impl Serialize,
) -> Result<T, ApiError> {
    let call = planned(registry, context, operation, input).await?;
    let output = registry.dispatch(&context.fresh(), operation, call).await?;
    serde_json::from_value(output).map_err(encoding_error)
}

fn manifest(store: &Store) -> Result<Manifest, ApiError> {
    let pin = |bytes| store.blobs().put(bytes).map_err(atoll_store::Error::from);
    Ok(Manifest {
        runtime_digest: pin(atoll_node::LOCAL_RUNTIME)?,
        configuration: pin(CONFIG)?,
        protocol: JAVA_PROTOCOL,
        distro: LOBBY.into(),
        content_release: None,
        game: None,
        game_manifest: None,
        secrets: Vec::new(),
        pack: None,
        map: None,
        world: WorldPolicy::ReadOnly,
        required_capabilities: Default::default(),
        resources: ResourceProfile {
            steady: Resources {
                cpu_millis: 500,
                memory_mib: STEADY_MEMORY_MIB,
            },
            startup: Resources {
                cpu_millis: 1_000,
                memory_mib: 1_024,
            },
        },
        capacity: Capacity {
            players: 20,
            ..Capacity::default()
        },
    })
}

fn dev_manifest(store: &Store) -> Result<Manifest, ApiError> {
    Ok(Manifest {
        distro: DEV.into(),
        world: WorldPolicy::CopyOnWrite,
        required_capabilities: [atoll_control::DEV_CAPABILITY.into(), "hot_reload".into()].into(),
        capacity: Capacity {
            players: 8,
            ..Capacity::default()
        },
        ..manifest(store)?
    })
}

pub(super) async fn provision(
    data: &Path,
    store: &Store,
    auth: &Authenticator,
    registry: &Registry,
) -> Result<Seed, ApiError> {
    provision_on(data, store, auth, registry, resources::measure()).await
}

async fn provision_on(
    data: &Path,
    store: &Store,
    auth: &Authenticator,
    registry: &Registry,
    measured: Option<Resources>,
) -> Result<Seed, ApiError> {
    let setup = auth.context(Principal::new(
        "local-setup",
        ["network.read", "network.write", "network.scale"],
    ));
    let node_dir = data.join("node");
    let proxy_dir = data.join("proxy");
    private_directory(&proxy_dir)?;
    let networks: Vec<Network> = read(registry, &setup, "network.list", json!({})).await?;
    let existing = networks.into_iter().find(|n| n.name == "default");
    let (key, forwarding) = keys(&node_dir, existing.is_none())?;
    let budget = measured.unwrap_or_else(|| {
        tracing::warn!("Could not measure this machine. Keeping saved reservations and using the minimum for new ones.");
        resources::MINIMUM
    });
    let network = match existing {
        Some(network) => network,
        None => {
            resources::remember_first_start(store, budget)?;
            apply(
                registry,
                &setup,
                "network.create",
                CreateNetwork {
                    name: "default".into(),
                    budget,
                    headroom: HEADROOM,
                },
            )
            .await?
        }
    };
    let network_id = network.id;
    // The owner holds moderation.staff, so it moderates and manages the staff
    // directory in every network without an entry. Further staff get their
    // limits through moderation.staff.set; nothing is written here. Never
    // replace a reviewed staff directory or enable address-wide actions by
    // default.
    let owner = auth.bootstrap_owner()?;
    let (credential_id, node_token) = auth.bind_local_node(network_id, &key)?;
    let (node, registered) = local_node(registry, &setup, &network, credential_id, budget).await?;
    let node_id = node.id;
    node_config(&node_dir, network_id, node_id)?;
    // A fresh pair means probing already ran out of ports. Leave the upgrade
    // pending for the next start instead of probing and warning twice.
    if (!registered || node.ports.len() > 2)
        && let Err(error) = ports::upgrade(registry, &setup, store, network_id, &node, budget).await
    {
        tracing::warn!(%error, "Could not finish local port setup. Continuing with the saved ports.");
    }
    if let Some(target) = measured
        && let Err(error) =
            resources::resize(registry, &setup, store, &network, &node, target).await
    {
        tracing::warn!(%error, "Could not resize the local network to fit this machine. Continuing with the saved reservations.");
    }
    let group = lobby(registry, &setup, store, network_id).await?;
    // Offer a private session on demand without reserving a server for it.
    ensure_template(registry, &setup, store, network_id, DEV).await?;
    let mut principal = Principal::new("local-control", ["network.read", "network.scale"]);
    principal.scope = format!("network:{network_id}");
    Ok(Seed {
        network_id,
        group_id: group.id,
        node_id,
        node_dir,
        proxy_dir,
        node_token,
        forwarding,
        address_key: *blake3::keyed_hash(&key, b"atoll local moderation addresses v1").as_bytes(),
        appeal_key: *blake3::keyed_hash(&key, b"atoll local ban appeals v1").as_bytes(),
        owner_exists: owner.is_some(),
        context: auth.context(principal),
        capacity: group.capacity.players,
    })
}

/// Add a port range without dropping existing reservations. Repeating the
/// same range changes nothing.
pub(super) async fn add_ports(
    registry: &Registry,
    auth: &Authenticator,
    seed: &Seed,
    range: PortRange,
) -> Result<(), ApiError> {
    let setup = auth.context(Principal::new(
        "local-setup",
        ["network.read", "network.write"],
    ));
    let scope = json!({"network_id": seed.network_id});
    let nodes: Vec<Node> = read(registry, &setup, "node.list", scope).await?;
    let node = nodes
        .into_iter()
        .find(|n| n.id == seed.node_id)
        .ok_or_else(conflicting_installation)?;
    let ports = widen(&node.ports, range);
    if ports == node.ports {
        return Ok(());
    }
    apply::<Node>(
        registry,
        &setup,
        "node.ports.set",
        SetNodePorts {
            network_id: seed.network_id,
            node_id: seed.node_id,
            ports,
        },
    )
    .await
    .map(drop)
}

// Ranges may not overlap, so those that touch the new one merge into it.
fn widen(ports: &[PortRange], mut range: PortRange) -> Vec<PortRange> {
    let mut kept = Vec::with_capacity(ports.len() + 1);
    for &old in ports {
        if old.first <= range.last && range.first <= old.last {
            range.first = range.first.min(old.first);
            range.last = range.last.max(old.last);
        } else {
            kept.push(old);
        }
    }
    kept.push(range);
    kept.sort_by_key(|r| r.first);
    kept
}

async fn local_node(
    registry: &Registry,
    setup: &Context,
    network: &Network,
    credential_id: TokenId,
    target: Resources,
) -> Result<(Node, bool), ApiError> {
    let network_id = network.id;
    let scope = json!({"network_id": network_id});
    let environments: Vec<Environment> =
        read(registry, setup, "environment.list", scope.clone()).await?;
    if !environments.iter().any(|e| e.name == ENVIRONMENT) {
        apply::<Environment>(
            registry,
            setup,
            "environment.create",
            CreateEnvironment {
                network_id,
                name: ENVIRONMENT.into(),
                production: false,
            },
        )
        .await?;
    }
    let nodes: Vec<Node> = read(registry, setup, "node.list", scope).await?;
    match nodes.into_iter().find(|n| n.name == "local") {
        Some(node)
            if node.credential_id == credential_id
                && node.environment.as_deref() == Some(ENVIRONMENT)
                && node.enrollment_id.is_none() =>
        {
            Ok((node, false))
        }
        Some(_) => Err(conflicting_installation()),
        None => {
            // A previous first start may have stopped after network.create.
            // Complete that pair before following a different measurement.
            let capacity = if network.headroom == HEADROOM {
                network.budget
            } else {
                target
            };
            let node = apply(
                registry,
                setup,
                "node.register",
                RegisterNode {
                    network_id,
                    name: "local".into(),
                    credential_id,
                    enrollment_id: None,
                    environment: Some(ENVIRONMENT.into()),
                    capacity,
                    headroom: HEADROOM,
                    ports: ports::local_ports(network_id, &[], target)?,
                    monthly_cost_cents: None,
                },
            )
            .await?;
            Ok((node, true))
        }
    }
}

async fn ensure_template(
    registry: &Registry,
    setup: &Context,
    store: &Store,
    network_id: NetworkId,
    name: &str,
) -> Result<Template, ApiError> {
    let scope = json!({"network_id": network_id});
    let templates: Vec<Template> = read(registry, setup, "template.list", scope).await?;
    let mut template = match templates.into_iter().find(|t| t.name == name) {
        Some(template) => template,
        None => {
            apply(
                registry,
                setup,
                "template.create",
                CreateTemplate {
                    network_id,
                    name: name.into(),
                },
            )
            .await?
        }
    };
    if template.revisions.is_empty() {
        let revision = apply::<Revision>(
            registry,
            setup,
            "template.publish",
            PublishTemplate {
                network_id,
                template_id: template.id,
                manifest: if name == DEV {
                    dev_manifest(store)?
                } else {
                    manifest(store)?
                },
            },
        )
        .await?;
        template
            .revisions
            .insert(revision.revision, revision.manifest);
    }
    Ok(template)
}

async fn lobby(
    registry: &Registry,
    setup: &Context,
    store: &Store,
    network_id: NetworkId,
) -> Result<Group, ApiError> {
    let template = ensure_template(registry, setup, store, network_id, LOBBY).await?;
    let scope = json!({"network_id": network_id});
    let groups: Vec<Group> = read(registry, setup, "group.list", scope).await?;
    let group = match groups.into_iter().find(|g| g.name == LOBBY) {
        Some(g)
            if g.kind == GroupKind::Lobby
                && g.environment == ENVIRONMENT
                && g.template_id == template.id =>
        {
            // The local agent has not started yet. After downtime its last
            // heartbeat can be stale. Supervision reconciles after reconnect.
            g
        }
        Some(_) => return Err(conflicting_installation()),
        None => {
            // The bundled lobby follows the default Kraken environment, so a
            // published release reaches it without any further step. One
            // change does both, so an interrupted start leaves neither.
            apply(
                registry,
                setup,
                "group.create",
                CreateGroup {
                    network_id,
                    name: LOBBY.into(),
                    environment: ENVIRONMENT.into(),
                    kind: GroupKind::Lobby,
                    dev_idle_seconds: None,
                    template_id: template.id,
                    revision: 1,
                    policy: Some(Policy::Fixed { replicas: 1 }),
                    placement: None,
                    capacity: None,
                    follow: Some(ENVIRONMENT.into()),
                },
            )
            .await?
        }
    };
    let pinned = template
        .revisions
        .get(&group.revision)
        .is_some_and(|manifest| manifest.content_release.is_some());
    follow_once(registry, setup, store, network_id, group, pinned).await
}

// A lobby from before content policies existed starts to follow like a new
// one. A release that an operator pinned by hand stays.
async fn follow_once(
    registry: &Registry,
    setup: &Context,
    store: &Store,
    network_id: NetworkId,
    mut group: Group,
    pinned: bool,
) -> Result<Group, ApiError> {
    let id = group.id;
    if store.read(|tx| tx.get(FOLLOWED, &id))?.is_some() {
        return Ok(group);
    }
    if group.content.is_none() && !pinned {
        let policy = SetContentPolicy {
            network_id,
            group_id: id,
            follow: Some(ENVIRONMENT.into()),
            accept_replacement: false,
        };
        match apply(registry, setup, "group.content.set", policy).await {
            Ok(updated) => group = updated,
            // Such as a lobby with writable worlds. It runs as before.
            Err(error) if error.code == ErrorCode::InvalidInput => {
                tracing::warn!(%error, "the lobby does not follow published content");
                return Ok(group);
            }
            Err(error) => return Err(error),
        }
        tracing::info!("the lobby now follows content published to dev");
    }
    store.write(|tx| {
        tx.put(FOLLOWED, &id, &(), None)?;
        Ok(())
    })?;
    Ok(group)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_control::{Instance, Phase, ScaleGroup};

    #[test]
    fn first_start_retries_the_identity_directory_sync() {
        let data = tempfile::tempdir().unwrap();
        let node = data.path().join("node");
        let failed = keys_with_sync(&node, true, |p| {
            if p == data.path() {
                return Err(io::Error::other("sync failed"));
            }
            Ok(())
        });
        assert!(matches!(failed, Err(e) if e.code == ErrorCode::Unavailable));
        let before = fs::read(node.join("identity.key")).unwrap();
        let mut synced = Vec::new();
        let (after, _) = keys_with_sync(&node, true, |p| {
            synced.push(p.to_owned());
            Ok(())
        })
        .unwrap();
        assert!(before == after);
        assert_eq!(synced, [node, data.path().to_owned()]);
    }

    #[test]
    fn an_added_port_range_keeps_the_reserved_ports() {
        let range = |first, last| PortRange { first, last };
        let old = [range(50_000, 50_000), range(50_010, 50_010)];
        let added = widen(&old, range(25_600, 25_631));
        assert_eq!(added, [range(25_600, 25_631), old[0], old[1]]);
        assert_eq!(widen(&added, range(25_600, 25_631)), added);
        let merged = widen(&added, range(50_005, 50_020));
        assert_eq!(merged, [added[0], old[0], range(50_005, 50_020)]);
    }

    #[tokio::test]
    async fn existing_lobby_waits_for_current_inventory_before_retry() -> anyhow::Result<()> {
        use super::super::{
            LobbyStartup, instances, local_inventory, reconcile, reconcile_startup,
        };
        use atoll_control::{
            Boundary, Change, Heartbeat, RUNTIME_LEASE, Report, SetNetworkResources,
        };
        use atoll_types::Timestamp;

        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let registry = atoll_auth::registry()?;
        let auth = Authenticator::new(store.clone());
        let first = provision(data.path(), &store, &auth, &registry).await?;
        let prior = &instances(&registry, &first, None).await?[0].assignment;
        let nodes: Vec<Node> = read(
            &registry,
            &first.context,
            "node.list",
            json!({"network_id":first.network_id}),
        )
        .await?;
        let boundary = Boundary::Node(first.network_id, nodes[0].credential_id);
        let sample: Heartbeat = serde_json::from_value(json!({
            "network_id":first.network_id, "node_id":first.node_id, "generation":1,
            "labels":[], "architecture":"test", "logical_cpus":4,
            "total_memory_bytes":4096, "available_memory_bytes":2048, "cpu_millis":0,
            "cached_digests":[], "instances":[]
        }))?;
        let heartbeat = |at| {
            store.write(|tx| {
                sample.preview(tx, &store, boundary, at)?.commit(tx)?;
                Ok(())
            })
        };
        let stale = Timestamp::now().checked_sub(RUNTIME_LEASE).unwrap();
        heartbeat(stale)?;
        // Another enrolled host can stay offline throughout this restart.
        // Its stale sample must neither accept nor block the local lobby.
        let remote = RegisterNode {
            network_id: first.network_id,
            name: "remote".into(),
            credential_id: TokenId::generate(),
            enrollment_id: None,
            environment: Some(ENVIRONMENT.into()),
            capacity: nodes[0].capacity,
            headroom: HEADROOM,
            ports: nodes[0].ports.clone(),
            monthly_cost_cents: None,
        };
        store.write(|tx| {
            let node = remote
                .preview(tx, &store, Boundary::Installation, stale)?
                .commit(tx)?;
            let other = Heartbeat {
                node_id: node.id,
                ..sample.clone()
            };
            other
                .preview(
                    tx,
                    &store,
                    Boundary::Node(first.network_id, node.credential_id),
                    stale,
                )?
                .commit(tx)?;
            Ok(())
        })?;
        let failed = Report {
            network_id: first.network_id,
            node_id: first.node_id,
            instance_id: prior.id,
            generation: prior.generation,
            phase: Phase::Failed,
            reason: "startup_failed".into(),
            capacity: None,
            map: None,
            outcome: None,
            restart: false,
        };
        store.write(|tx| {
            failed
                .preview(tx, &store, boundary, Timestamp::now())?
                .commit(tx)?;
            Ok(())
        })?;
        let next = provision(data.path(), &store, &auth, &registry).await?;
        let started = Timestamp::now();
        assert!(!local_inventory(&registry, &next, started).await?);
        assert!(reconcile(&registry, &next).await.is_err());
        assert_eq!(
            instances(&registry, &next, None).await?[0].phase,
            Phase::Failed
        );
        heartbeat(Timestamp::now())?;
        assert!(local_inventory(&registry, &next, started).await?);
        // A temporary shortage must not consume the one retry for a
        // previous failure. Automatic scaling cannot clear its quarantine.
        let resize = |cpu_millis| {
            store.write(|tx| {
                SetNetworkResources {
                    network_id: next.network_id,
                    budget: Resources {
                        cpu_millis,
                        memory_mib: 2816,
                    },
                    headroom: HEADROOM,
                }
                .preview(tx, &store, Boundary::Installation, Timestamp::now())?
                .commit(tx)?;
                Ok(())
            })
        };
        let startup = std::time::Instant::now();
        let request = |state| reconcile_startup(&registry, &next, startup, state);
        resize(1000)?;
        let waiting = request(LobbyStartup::Pending).await?;
        assert_eq!(waiting, LobbyStartup::WaitingForRoom);
        assert_eq!(request(waiting).await?, waiting);
        resize(1500)?;
        let errors = atoll_control::scaling::run_once(&store, Timestamp::now())?;
        assert!(errors[&next.group_id].message.contains("Failed generation"));
        assert_eq!(request(waiting).await?, LobbyStartup::Requested);
        let after = instances(&registry, &next, None).await?;
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].phase, Phase::Assigned);
        assert_eq!(after[0].assignment.generation, prior.generation + 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_lobby_from_an_earlier_version_starts_to_follow_once() -> anyhow::Result<()> {
        const DESIRED: Table<NetworkId, Value> = Table::new("control.desired", 1);
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let registry = atoll_auth::registry()?;
        let auth = Authenticator::new(store.clone());
        let first = provision(data.path(), &store, &auth, &registry).await?;
        let setup = auth.context(Principal::new(
            "local-setup",
            ["network.read", "network.write", "network.scale"],
        ));
        let read_group = async |id: GroupId| {
            let input = json!({"network_id": first.network_id, "group_id": id});
            read::<Group>(&registry, &setup, "group.get", input).await
        };
        let template = read_group(first.group_id).await?.template_id;
        let other: Group = apply(
            &registry,
            &setup,
            "group.create",
            CreateGroup {
                network_id: first.network_id,
                name: "second".into(),
                environment: ENVIRONMENT.into(),
                kind: GroupKind::Lobby,
                dev_idle_seconds: None,
                template_id: template,
                revision: 1,
                policy: Some(Policy::Fixed { replicas: 0 }),
                placement: None,
                capacity: None,
                follow: None,
            },
        )
        .await?;
        // Stored state as an earlier version left it, with or without a pin.
        let downgrade = |pin: Option<atoll_types::ReleaseId>| {
            store.write(|tx| {
                let mut state = tx.get(DESIRED, &first.network_id)?.unwrap().value;
                state["groups"][first.group_id.to_string()]
                    .as_object_mut()
                    .unwrap()
                    .remove("content");
                state["templates"][template.to_string()]["revisions"]["1"]["content_release"] =
                    json!(pin);
                tx.put(DESIRED, &first.network_id, &state, None)?;
                tx.delete(FOLLOWED, &first.group_id, None)?;
                Ok(())
            })
        };
        downgrade(None)?;
        assert!(read_group(first.group_id).await?.content.is_none());
        provision(data.path(), &store, &auth, &registry).await?;
        let lobby = read_group(first.group_id).await?;
        assert_eq!(
            lobby.content.map(|c| c.follow).as_deref(),
            Some(ENVIRONMENT)
        );
        assert!(read_group(other.id).await?.content.is_none());
        // Only once: the operator's decision holds from then on.
        let clear = SetContentPolicy {
            network_id: first.network_id,
            group_id: first.group_id,
            follow: None,
            accept_replacement: false,
        };
        apply::<Group>(&registry, &setup, "group.content.set", clear).await?;
        provision(data.path(), &store, &auth, &registry).await?;
        assert!(read_group(first.group_id).await?.content.is_none());
        // A release pinned by hand was a decision as well.
        downgrade(Some(atoll_types::ReleaseId::generate()))?;
        provision(data.path(), &store, &auth, &registry).await?;
        assert!(read_group(first.group_id).await?.content.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn startup_requires_a_lobby_for_a_minimum_with_no_ready_buffer() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let registry = atoll_auth::registry()?;
        let auth = Authenticator::new(store.clone());
        let seed = provision(data.path(), &store, &auth, &registry).await?;
        apply::<Group>(
            &registry,
            &seed.context,
            "group.scaling.set",
            json!({
                "network_id": seed.network_id, "group_id": seed.group_id,
                "policy": {"ready_buffer": {"ready": 0, "max": 1}},
                "counter": {"unit": "players", "minimum": 1}
            }),
        )
        .await?;
        let next = provision(data.path(), &store, &auth, &registry).await?;
        assert_eq!(super::super::lobby_plan(&registry, &next).await?.target, 1);
        Ok(())
    }

    #[tokio::test]
    async fn repeated_setup_keeps_the_node_pins_and_operator_policy() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let registry = atoll_auth::registry()?;
        let auth = Authenticator::new(store.clone());
        let first = provision(data.path(), &store, &auth, &registry).await?;
        assert!(!first.owner_exists);
        assert_eq!(super::super::lobby_plan(&registry, &first).await?.target, 1);
        let scope = json!({"network_id":first.network_id});
        let initial: Vec<Instance> =
            read(&registry, &first.context, "instance.list", scope.clone()).await?;
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].phase, Phase::Assigned);
        // The first lobby follows from the start. A restart must not turn
        // this on again after an operator cleared it.
        let group = json!({"network_id":first.network_id,"group_id":first.group_id});
        let lobby: Group = read(&registry, &first.context, "group.get", group.clone()).await?;
        assert_eq!(
            lobby.content.map(|c| c.follow).as_deref(),
            Some(ENVIRONMENT)
        );
        let setup = auth.context(Principal::new("local-setup", ["network.write"]));
        apply::<Group>(
            &registry,
            &setup,
            "group.content.set",
            SetContentPolicy {
                network_id: first.network_id,
                group_id: first.group_id,
                follow: None,
                accept_replacement: false,
            },
        )
        .await?;
        apply::<Group>(
            &registry,
            &first.context,
            "group.scale",
            ScaleGroup {
                network_id: first.network_id,
                group_id: first.group_id,
                replicas: 0,
                expires_at: None,
            },
        )
        .await?;
        let restored = Authenticator::new(store.clone());
        let next = provision(data.path(), &store, &restored, &registry).await?;
        assert_eq!(super::super::lobby_plan(&registry, &next).await?.target, 0);
        assert_eq!(next.network_id, first.network_id);
        assert_eq!(next.node_id, first.node_id);
        assert_eq!(next.group_id, first.group_id);
        let lobby: Group = read(&registry, &next.context, "group.get", group).await?;
        assert!(lobby.content.is_none());
        assert!(next.forwarding == first.forwarding);
        assert!(next.node_token != first.node_token);
        let templates: Vec<Template> =
            read(&registry, &next.context, "template.list", scope).await?;
        assert_eq!(templates.len(), 2);
        for (name, expected) in [(LOBBY, manifest(&store)?), (DEV, dev_manifest(&store)?)] {
            let template = templates.iter().find(|t| t.name == name).unwrap();
            assert_eq!(template.revisions.len(), 1);
            assert_eq!(template.revisions[&1], expected);
        }
        fs::remove_file(first.node_dir.join("identity.key"))?;
        let failed = provision(data.path(), &store, &restored, &registry).await;
        assert!(matches!(
            failed,
            Err(ApiError {
                code: ErrorCode::Conflict,
                ..
            })
        ));
        Ok(())
    }
}
