//! Local sessions and operator-mounted, stopped node roots. A binding covers
//! each enrolled host and the mounted directory identities, never a path from
//! a request. Leases exclude a replacement agent while a projection is read.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use atoll_store::{BlobId, ReadTransaction, Snapshot};
use atoll_types::{InstanceId, NetworkId, NodeId};
use atoll_world::player_files;
use serde::{Deserialize, Serialize};

use super::{Erasure, PENDING, exists, invalid, read};
use crate::repository::DESIRED;

const DETACHED: &str = "privacy-nodes";

/// Opaque plan precondition. No private filesystem names or infrastructure
/// details appear in the plan or the detached request.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    digest: BlobId,
    /// Number of stopped node roots mounted for this network.
    pub detached: usize,
}

#[derive(Default)]
pub(super) struct Group {
    pub roots: BTreeMap<PathBuf, BlobId>,
    pub failed: bool,
    enrolled: BTreeMap<NodeId, Option<String>>,
    attached: BTreeMap<NodeId, BlobId>,
    detached: usize,
}

impl Group {
    pub(super) fn complete(&self) -> bool {
        !self.failed
            && self
                .enrolled
                .keys()
                .all(|node| self.attached.contains_key(node))
    }

    fn binding(&self) -> io::Result<Binding> {
        if !self.complete() {
            return Err(invalid());
        }
        Ok(Binding {
            digest: BlobId::digest(&serde_json::to_vec(&(&self.enrolled, &self.attached))?),
            detached: self.detached,
        })
    }
}

/// Root inventory of one sweep. Locks remain held until the store transaction
/// acknowledges the same roots, even if an operator moves a mount meanwhile.
#[derive(Default)]
pub(super) struct Inventory {
    pub groups: BTreeMap<NetworkId, Group>,
    leases: Vec<File>,
}

fn identity(root: &Path) -> io::Result<(Vec<u8>, NetworkId, NodeId, String)> {
    let bytes = read(&root.join("identity.json"), 4096)?;
    let (_, network, node, environment): (String, NetworkId, NodeId, String) =
        serde_json::from_slice(&bytes)?;
    if environment.is_empty()
        || environment.len() > 64
        || !environment
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
    {
        return Err(invalid());
    }
    Ok((bytes, network, node, environment))
}

fn anchor(hash: &mut blake3::Hasher, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        if meta.is_symlink() {
            return Err(invalid());
        }
        hash.update(&meta.dev().to_le_bytes());
        hash.update(&meta.ino().to_le_bytes());
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (hash, path);
        // Bind mounts need a reliable identity across an unmount and remount.
        Err(invalid())
    }
}

fn lease(path: &Path, required: bool, leases: &mut Vec<File>) -> io::Result<()> {
    if !exists(path, false)? {
        return if required { Err(invalid()) } else { Ok(()) };
    }
    let file = File::open(path)?;
    file.try_lock_shared().map_err(|_| invalid())?;
    leases.push(file);
    Ok(())
}

fn generations(
    assigned: &Path,
    detached: bool,
    leases: &mut Vec<File>,
    hash: &mut blake3::Hasher,
) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    let mut pinned = Vec::new();
    for entry in fs::read_dir(assigned)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.parse::<InstanceId>().is_ok())
        {
            continue;
        }
        let folder = entry.path();
        if !exists(&folder, true)? {
            continue;
        }
        if detached {
            pinned.push(folder.clone());
        }
        let root = folder.join("data");
        if exists(&root, true)? {
            if detached {
                pinned.push(root.clone());
                let world = root.join("world");
                if exists(&world, true)? {
                    pinned.push(world);
                }
            }
            result.push(root);
        }
        for attempt in fs::read_dir(&folder)? {
            let attempt = attempt?;
            if !attempt
                .file_name()
                .to_str()
                .is_some_and(|s| s.parse::<u64>().is_ok())
            {
                continue;
            }
            let generation = attempt.path();
            if !exists(&generation, true)? {
                continue;
            }
            if detached {
                pinned.push(generation.clone());
                let world = generation.join("world");
                if exists(&world, true)? {
                    pinned.push(world);
                }
                lease(&generation.join("monitor.lock"), false, leases)?;
                lease(&generation.join("server.lock"), false, leases)?;
                // Legacy processes may lack the inherited server lock. A
                // claimed generation still needs a terminal receipt.
                let status = generation.join("status.json");
                if exists(&status, false)? {
                    #[derive(Deserialize)]
                    struct Status {
                        exit: Option<String>,
                    }
                    if serde_json::from_slice::<Status>(&read(&status, 1024 * 1024)?)?
                        .exit
                        .is_none_or(|value| value.is_empty())
                    {
                        return Err(invalid());
                    }
                } else if exists(&generation.join("launch.json"), false)? {
                    return Err(invalid());
                }
            }
            if exists(&generation.join("world"), true)?
                || exists(&generation.join("console"), true)?
                || exists(&generation.join(PENDING), true)?
                || player_files::has_scratch(&generation).map_err(|_| invalid())?
                || player_files::has_live_reports(&generation).map_err(|_| invalid())?
            {
                result.push(generation);
            }
        }
    }
    pinned.sort_unstable();
    for path in pinned {
        let rel = path.strip_prefix(assigned).map_err(|_| invalid())?;
        hash.update(rel.as_os_str().as_encoded_bytes());
        anchor(hash, &path)?;
    }
    Ok(result)
}

impl Inventory {
    // Validate only the part of desired state that determines ownership.
    // Heartbeats and unrelated deployments must not invalidate a survey.
    pub(super) fn current(
        &self,
        tx: &impl ReadTransaction,
        network: NetworkId,
    ) -> io::Result<bool> {
        let enrolled: BTreeMap<_, _> = tx
            .get(DESIRED, &network)
            .map_err(|_| invalid())?
            .into_iter()
            .flat_map(|row| row.value.nodes)
            .filter(|(_, node)| node.enrollment_id.is_none())
            .map(|(id, node)| (id, node.environment))
            .collect();
        Ok(self
            .groups
            .get(&network)
            .map_or_else(|| enrolled.is_empty(), |g| g.enrolled == enrolled))
    }

    pub(super) fn open(tx: &Snapshot, data: &Path, scope: Option<NetworkId>) -> io::Result<Self> {
        let mut inventory = Self::default();
        let mut owners = BTreeMap::new();
        tx.visit(DESIRED, |network, row| {
            for (id, node) in row.value.nodes {
                if node.enrollment_id.is_some() {
                    continue;
                }
                if owners.insert(id, network).is_some() {
                    return Err(invalid().into());
                }
                if scope.is_none_or(|wanted| wanted == network) {
                    inventory
                        .groups
                        .entry(network)
                        .or_default()
                        .enrolled
                        .insert(id, node.environment);
                }
            }
            Ok(())
        })
        .map_err(|_| invalid())?;

        let local = data.join("node");
        if exists(&local, true)? {
            if exists(&local.join("identity.json"), false)? {
                inventory.host(&local, scope, None, None)?;
            } else {
                for entry in fs::read_dir(local)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() && exists(&entry.path().join("instances"), true)?
                    {
                        return Err(invalid());
                    }
                }
            }
        }
        let detached = data.join(DETACHED);
        if exists(&detached, true)? {
            for entry in fs::read_dir(detached)? {
                let entry = entry?;
                let id = entry
                    .file_name()
                    .to_str()
                    .and_then(|s| s.parse::<NodeId>().ok())
                    .ok_or_else(invalid)?;
                inventory.host(&entry.path(), scope, Some(id), owners.get(&id).copied())?;
            }
        }
        Ok(inventory)
    }

    fn host(
        &mut self,
        root: &Path,
        scope: Option<NetworkId>,
        mounted: Option<NodeId>,
        mut owner: Option<NetworkId>,
    ) -> io::Result<()> {
        // The enrollment locates a detached host even if its identity file
        // is missing or damaged. Never assign that failure to a peer network.
        if scope.zip(owner).is_some_and(|(wanted, n)| wanted != n) {
            return Ok(());
        }
        let result = (|| {
            // An empty mount point is absent. Bindings still require every
            // enrolled host to be present at planning and publication.
            if mounted.is_some()
                && (!exists(root, true)? || fs::read_dir(root)?.next().transpose()?.is_none())
            {
                return Ok(());
            }
            let identity = identity(root)?;
            let network = *owner.get_or_insert(identity.1);
            if scope.is_some_and(|n| n != network) {
                return Ok(());
            }
            if network != identity.1 {
                return Err(invalid());
            }
            self.attach(root, mounted, identity)
        })();
        match (result, scope, owner) {
            (Err(_), None, Some(network)) => {
                self.groups.entry(network).or_default().failed = true;
                Ok(())
            }
            (result, _, _) => result,
        }
    }

    fn attach(
        &mut self,
        root: &Path,
        mounted: Option<NodeId>,
        (bytes, network, node, env): (Vec<u8>, NetworkId, NodeId, String),
    ) -> io::Result<()> {
        let group = self.groups.entry(network).or_default();
        let mut paths = Vec::new();
        let mut hash = blake3::Hasher::new();
        hash.update(&bytes);
        hash.update(&[u8::from(mounted.is_some())]);
        if group
            .enrolled
            .get(&node)
            .and_then(Option::as_ref)
            .is_some_and(|allowed| *allowed != env)
        {
            return Err(invalid());
        }
        let dir = root.join(&env);
        let assigned = dir.join("instances");
        if let Some(expected) = mounted {
            if expected != node || !exists(&dir, true)? || !exists(&assigned, true)? {
                return Err(invalid());
            }
            if !group.enrolled.contains_key(&node) {
                return Err(invalid());
            }
            lease(&root.join("agent.lock"), true, &mut self.leases)?;
            for path in [root, &dir, &assigned] {
                anchor(&mut hash, path)?;
            }
            anchor(&mut hash, &root.join("identity.json"))?;
            anchor(&mut hash, &root.join("agent.lock"))?;
            group.detached += 1;
        } else {
            // The local host is live, so generations can change at any point.
            // Verify its assigned directory still exists after registration.
            if group.enrolled.contains_key(&node)
                && (!exists(&dir, true)? || !exists(&assigned, true)?)
            {
                return Err(invalid());
            }
            // Local build sessions belong to the same integrated installation.
            let build = root.with_file_name("build");
            if exists(&build, true)? {
                for entry in fs::read_dir(build)? {
                    let entry = entry?;
                    if entry
                        .file_name()
                        .to_str()
                        .is_some_and(|s| s.starts_with("build-"))
                        && exists(&entry.path(), true)?
                    {
                        let instance = entry.path().join("instance");
                        if exists(&instance, true)? {
                            paths.push(instance);
                        }
                    }
                }
            }
        }
        if exists(&dir, true)? && exists(&assigned, true)? {
            paths.extend(generations(
                &assigned,
                mounted.is_some(),
                &mut self.leases,
                &mut hash,
            )?);
        }
        let fingerprint = BlobId::digest(hash.finalize().as_bytes());
        if group.attached.insert(node, fingerprint).is_some() {
            return Err(invalid());
        }
        group
            .roots
            .extend(paths.into_iter().map(|root| (root, fingerprint)));
        Ok(())
    }

    pub(super) fn binding(&self, network: NetworkId) -> io::Result<Binding> {
        self.groups
            .get(&network)
            .map_or_else(|| Group::default().binding(), Group::binding)
    }

    pub(super) fn unchanged(&self, current: &Self) -> bool {
        self.groups.len() == current.groups.len()
            && self.groups.iter().all(|(network, group)| {
                group.complete()
                    && current
                        .groups
                        .get(network)
                        .is_some_and(|other| other.complete() && group.attached == other.attached)
            })
    }

    pub(super) fn pins(&self, network: NetworkId) -> Vec<BlobId> {
        self.groups
            .get(&network)
            .into_iter()
            .flat_map(|group| group.attached.values().copied())
            .collect()
    }

    /// The plan and publication bind the exact inventory. From that point,
    /// newly enrolled hosts cannot invalidate an already committed deletion.
    /// Every host that existed at publication must still be accounted for.
    pub(super) fn covers(&self, job: &Erasure) -> bool {
        let Some(group) = self.groups.get(&job.network) else {
            return false;
        };
        if group.failed {
            return false;
        }
        if job.hosts.is_empty() {
            return !group.attached.is_empty()
                && group
                    .binding()
                    .is_ok_and(|current| job.binding.is_none_or(|old| current == old));
        }
        job.hosts
            .iter()
            .all(|pin| group.attached.values().any(|mounted| pin == mounted))
    }
}

/// A preflight inventory. Keep this value alive until the writer commits.
pub struct Mounts {
    pub(super) network: NetworkId,
    pub(super) inventory: Inventory,
}

impl Mounts {
    /// Walk and lease a single network outside the store writer.
    pub fn open(tx: &Snapshot, network: NetworkId) -> io::Result<Self> {
        let inventory = Inventory::open(tx, tx.data_dir(), Some(network))?;
        inventory.binding(network)?;
        Ok(Self { network, inventory })
    }

    /// Check the catalog only. This never accesses the filesystem.
    pub fn checked(&self, tx: &impl ReadTransaction, network: NetworkId) -> io::Result<Binding> {
        if self.network != network || !self.inventory.current(tx, network)? {
            return Err(invalid());
        }
        self.inventory.binding(network)
    }
}

/// Bind the same mounted installation to the plan, admission and publication.
pub fn binding(tx: &Snapshot, data: &Path, network: NetworkId) -> io::Result<Binding> {
    Inventory::open(tx, data, Some(network))?.binding(network)
}

#[cfg(all(test, unix))]
mod tests;
