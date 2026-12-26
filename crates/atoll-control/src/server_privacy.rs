//! Data owned by managed nodes and the integrated build host. The server and the
//! control process never write the world concurrently. A committed deletion
//! is handed off by stable ID and consumed after drain or before the next
//! generation loads the world.

mod console;
mod roots;

pub use atoll_world::player_files::live_report;
pub use console::pending_commands;
use roots::Inventory;
pub use roots::{Binding, Mounts, binding};

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use atoll_store::{BlobId, Snapshot, Storage, Store, WriteTx};
use atoll_types::{NetworkId, PlayerId, Timestamp};
use atoll_world::player_files::{self, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    CLICK_LIFETIME_MS, CLICKS_DIR, GameRecord, LIVE_FILE, LiveFile, MenuClick,
    RESULTS_REPORT_BYTES,
    privacy::{Fences, Subject},
};

const PENDING: &str = ".atoll-privacy";
const LIVE_FOR: Duration = Duration::from_secs(15);

/// Only one-way lookup keys remain while the control process hands work to a
/// node. The world itself needs only the game identity selector.
#[derive(Serialize, Deserialize)]
pub struct Erasure {
    network: NetworkId,
    who: Selector,
    #[serde(default)]
    staged: bool,
    #[serde(default)]
    binding: Option<Binding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hosts: Vec<BlobId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    arguments: Vec<BlobId>,
}

impl Erasure {
    /// Capture the verified game identity without retaining a raw UUID.
    pub fn new(network: NetworkId, player: PlayerId) -> Self {
        Self {
            network,
            who: Selector::new(network, player),
            staged: false,
            binding: None,
            hosts: Vec::new(),
            arguments: Vec::new(),
        }
    }

    /// Scope of the acknowledgement after the last save.
    pub fn network(&self) -> NetworkId {
        self.network
    }

    /// Rejoining this network before the final save is cleaned could restore
    /// the old inventory or erase progress from the new session.
    pub fn blocks_login(&self, network: NetworkId, player: PlayerId) -> bool {
        self.network == network && self.who == Selector::new(network, player)
    }

    /// Bind a committed request to the same enrolled hosts and offline mounts
    /// that will be checked again before delivery and acknowledgment.
    pub fn bind(
        &mut self,
        tx: &impl atoll_store::ReadTransaction,
        mounts: &Mounts,
    ) -> io::Result<bool> {
        let inventory = &mounts.inventory;
        self.binding = Some(mounts.checked(tx, self.network)?);
        self.hosts = inventory.pins(self.network);
        Ok(inventory
            .groups
            .get(&self.network)
            .is_some_and(|group| !group.roots.is_empty()))
    }

    /// Record the first durable delivery, even if a world is still draining.
    pub fn mark_staged(&mut self) -> bool {
        self.arguments.clear();
        !std::mem::replace(&mut self.staged, true)
    }
}

fn invalid() -> io::Error {
    io::Error::other("Cannot verify managed player files")
}

fn exists(path: &Path, directory: bool) -> io::Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(invalid());
    }
    #[cfg(unix)]
    if !directory && std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(invalid());
    }
    Ok(true)
}

fn read(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    if !exists(path, false)? {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(invalid());
    }
    Ok(bytes)
}

/// Expiry boundaries shared by export, preview and collection.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Current clock of the caller.
    pub now: Timestamp,
    /// Exclusive lower bound for pending or refused game results.
    pub results_after: Timestamp,
}

fn json_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    if exists(dir, true)? {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path
                .extension()
                .is_some_and(|ext| ext == "json" || (dir.ends_with("refused") && ext == "invalid"))
                && exists(&path, false)?
            {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn expired(at: Timestamp, now: Timestamp, duration: Duration) -> bool {
    now.duration_since(at).is_some_and(|age| age >= duration)
}

#[derive(Default)]
struct Scan {
    erasure_only: bool,
    found: bool,
    rows: Vec<Value>,
    expired: usize,
    blocked: bool,
}

impl Scan {
    // A publisher may be between writing its private file and renaming it.
    // A failed writer leaves no durable receipt, so an abandoned partial is
    // neither a delivery nor a source of exportable data.
    fn partials(&mut self, root: &Path, now: Timestamp, purge: bool) -> io::Result<()> {
        let now = SystemTime::try_from(now.into_jiff()).map_err(|_| invalid())?;
        for dir in [
            root.to_owned(),
            root.join(CLICKS_DIR),
            root.join("results"),
            root.join("refused"),
        ] {
            if !exists(&dir, true)? {
                continue;
            }
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if entry.file_type()?.is_dir()
                    || !(entry
                        .file_name()
                        .to_str()
                        .is_some_and(player_files::temporary_name)
                        || (dir.ends_with("results")
                            && path.extension().is_some_and(|s| s == "partial")))
                {
                    continue;
                }
                if !exists(&path, false)? {
                    continue;
                }
                let info = match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    result => result?,
                };
                if now
                    .duration_since(info.modified()?)
                    .is_ok_and(|age| age >= Duration::from_secs(60))
                {
                    self.expired += 1;
                    if purge {
                        remove(&path)?;
                    }
                } else {
                    self.blocked = true;
                }
            }
        }
        Ok(())
    }

    fn buffers(
        &mut self,
        root: &Path,
        limits: Limits,
        subject: Option<&Subject<'_>>,
        purge: Option<&[&Erasure]>,
    ) -> io::Result<()> {
        for path in json_files(&root.join(CLICKS_DIR))? {
            let bytes = match read(&path, 4096) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            let click = serde_json::from_slice::<MenuClick>(&bytes).ok();
            let due = !self.erasure_only
                && click.as_ref().is_none_or(|c| {
                    expired(c.at, limits.now, Duration::from_millis(CLICK_LIFETIME_MS))
                });
            self.expired += usize::from(due);
            if let Some(click) = &click
                && subject.is_some_and(|p| p.player == click.player)
            {
                self.found = true;
                if !due {
                    self.rows
                        .push(json!({"click_at":click.at,"slot":click.slot}));
                }
            }
            if let Some(purge) = purge
                && (due
                    || click.as_ref().is_some_and(|c| {
                        purge.iter().any(|p| p.who.matches(&c.player.to_string()))
                    }))
            {
                remove(&path)?;
            }
        }
        let path = root.join(LIVE_FILE);
        if exists(&path, false)? {
            let file = match read(&path, 2 * 1024 * 1024) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                result => serde_json::from_slice::<LiveFile>(&result?).ok(),
            };
            let due = !self.erasure_only
                && file
                    .as_ref()
                    .is_none_or(|file| expired(file.at, limits.now, LIVE_FOR));
            self.expired += usize::from(due);
            if let (Some(file), Some(who)) = (&file, subject)
                && let Some(place) = file.values.queue.get(&who.player)
            {
                self.found = true;
                if !due {
                    self.rows.push(json!({"queue_position":place}));
                }
            }
            // This is a replaceable snapshot. Never publish an older queue
            // over a fresh response from a concurrently running node.
            if let Some(purge) = purge
                && (due
                    || file.is_some_and(|file| {
                        file.values
                            .queue
                            .keys()
                            .any(|id| purge.iter().any(|p| p.who.matches(&id.to_string())))
                    }))
            {
                remove(&path)?;
            }
        }
        Ok(())
    }

    fn rounds(
        &mut self,
        root: &Path,
        limits: Limits,
        network: NetworkId,
        fences: &Fences,
        subject: Option<&Subject<'_>>,
        purge: bool,
    ) -> io::Result<()> {
        let cutoff =
            SystemTime::try_from(limits.results_after.into_jiff()).map_err(|_| invalid())?;
        for folder in ["results", "refused"] {
            for path in json_files(&root.join(folder))? {
                let metadata = match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    result => result?,
                };
                let modified = metadata.modified()?;
                let isolated = path.extension().is_some_and(|ext| ext == "invalid");
                let bytes = if isolated || metadata.len() > RESULTS_REPORT_BYTES as u64 {
                    Vec::new()
                } else {
                    match read(&path, RESULTS_REPORT_BYTES) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        result => result?,
                    }
                };
                let record = serde_json::from_slice::<GameRecord>(&bytes).ok();
                let due = !self.erasure_only
                    && (record.as_ref().is_some_and(|r| fences.expired(r))
                        || record
                            .as_ref()
                            .and_then(|r| r.sealed_at)
                            .map_or(modified <= cutoff, |at| at <= limits.results_after));
                self.expired += usize::from(due);
                if due && purge {
                    remove(&path)?;
                    continue;
                }
                let Some(mut record) = record else {
                    if folder == "refused" {
                        // This outbox has already rejected the report. Keep it
                        // outside the retry and backup paths until expiry.
                        if purge && !isolated {
                            let name = format!("{}.invalid", atoll_types::OperationId::generate());
                            fs::rename(&path, path.with_file_name(name))?;
                            tracing::warn!(
                                "Set aside an unreadable refused game report. Review the node's refused folder"
                            );
                        }
                    } else {
                        self.blocked |= !due;
                    }
                    continue;
                };
                if let Some(who) = subject {
                    self.found |= who.mentioned(&record);
                    if !due && let Some(row) = who.export(&record) {
                        self.rows.push(json!({"round":row}));
                    }
                }
                if purge {
                    let before = record.clone();
                    fences.scrub(network, &mut record);
                    if record != before && exists(&path, false)? {
                        player_files::publish(&path, &serde_json::to_vec(&record)?, Some(modified))
                            .map_err(|_| invalid())?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// A durable position in an ordered installation survey. The digest fences
/// root insertion, removal and replacement between two pages.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Survey {
    layout: BlobId,
    root: usize,
    region: Option<player_files::RegionCursor>,
}

impl Mounts {
    /// Survey one instance and at most four entity regions in a worker turn.
    pub fn page(
        &self,
        tx: &Snapshot,
        who: &crate::console_privacy::Subject<'_>,
        limits: Limits,
        export: bool,
        cursor: Option<Survey>,
    ) -> io::Result<(Vec<Value>, Option<Survey>)> {
        let network = who.network;
        let binding = self.checked(tx, network)?;
        let group = self.inventory.groups.get(&network);
        let mut hash = blake3::Hasher::new();
        hash.update(&serde_json::to_vec(&binding)?);
        if let Some(group) = group {
            for root in group.roots.keys() {
                hash.update(root.as_os_str().as_encoded_bytes());
                hash.update(&[0]);
            }
        }
        let layout = BlobId::digest(hash.finalize().as_bytes());
        if cursor.is_some_and(|c| c.layout != layout) {
            return Err(invalid());
        }
        let index = cursor.map_or(0, |c| c.root);
        let Some(group) = group else {
            return Ok((Vec::new(), None));
        };
        let Some(root) = group.roots.keys().nth(index) else {
            return Ok((Vec::new(), None));
        };
        let region = cursor.and_then(|c| c.region);
        let (rows, more) = player_files::inspect_page(
            root,
            Selector::new(network, who.player),
            limits.now,
            export,
            region,
        )
        .map_err(|_| invalid())?;
        let mut scan = Scan {
            rows,
            ..Scan::default()
        };
        if region.is_none() {
            let player = Subject {
                network,
                player: who.player,
                names: who.names,
            };
            let fences = Fences::load(tx, network).map_err(|_| invalid())?;
            scan.commands(root, limits.now, Some(who), None)?;
            scan.buffers(root, limits, Some(&player), None)?;
            scan.rounds(root, limits, network, &fences, Some(&player), false)?;
            if scan.blocked {
                return Err(invalid());
            }
        }
        let root = index + usize::from(more.is_none());
        let next = (root < group.roots.len()).then_some(Survey {
            layout,
            root,
            region: more,
        });
        Ok((scan.rows, next))
    }
}

/// Read only this network's saved state, including in-progress server files.
pub fn inspect(
    tx: &Snapshot,
    who: &crate::console_privacy::Subject<'_>,
    limits: Limits,
    export: bool,
) -> io::Result<(bool, Vec<Value>)> {
    let mut scan = Scan::default();
    let network = who.network;
    let inventory = Inventory::open(tx, tx.data_dir(), Some(network))?;
    inventory.binding(network)?;
    if let Some(group) = inventory.groups.get(&network) {
        let selector = Selector::new(network, who.player);
        let player = Subject {
            network,
            player: who.player,
            names: who.names,
        };
        let fences = Fences::load(tx, network).map_err(|_| invalid())?;
        for root in group.roots.keys() {
            let (found, rows) =
                player_files::inspect(root, selector, limits.now, export).map_err(|_| invalid())?;
            scan.found |= found;
            scan.rows.extend(rows);
            scan.commands(root, limits.now, Some(who), None)?;
            scan.buffers(root, limits, Some(&player), None)?;
            scan.rounds(root, limits, network, &fences, Some(&player), false)?;
        }
    }
    if scan.blocked {
        return Err(invalid());
    }
    Ok((scan.found, scan.rows))
}

/// Count expired name cache and enforcement entries, clicks, live snapshots
/// and outbox records.
pub fn preview(tx: &Snapshot, limits: Limits) -> io::Result<usize> {
    let mut scan = Scan::default();
    let inventory = Inventory::open(tx, tx.data_dir(), None)?;
    for (&network, group) in &inventory.groups {
        if group.failed {
            continue;
        }
        let fences = Fences::load(tx, network).map_err(|_| invalid())?;
        for root in group.roots.keys() {
            scan.partials(root, limits.now, false)?;
            scan.commands(root, limits.now, None, None)?;
            scan.expired += player_files::expired_lists(root, limits.now).map_err(|_| invalid())?;
            scan.buffers(root, limits, None, None)?;
            scan.rounds(root, limits, network, &fences, None, false)?;
        }
    }
    Ok(scan.expired)
}

/// Active native restrictions preserved through an erasure. Only opaque
/// review keys and deadlines cross the server file boundary.
fn held_bans(
    network: NetworkId,
    group: &roots::Group,
    now: Timestamp,
) -> io::Result<HashMap<BlobId, Option<Timestamp>>> {
    let mut active = HashMap::new();
    for root in group.roots.keys() {
        active.extend(player_files::held_bans(root, network, now).map_err(|_| invalid())?);
    }
    Ok(active)
}

/// Deliver only committed work, in a namespace hidden from workspace reads.
/// A crash before the database acknowledgment repeats the same file names.
fn stage(
    network: NetworkId,
    group: &roots::Group,
    store: &Store,
    limits: Limits,
    jobs: &[(BlobId, Erasure)],
    sweep: bool,
) -> io::Result<HashSet<PathBuf>> {
    let mut receipts = HashSet::new();
    let fences = store
        .read(|tx| Fences::load(tx, network))
        .map_err(|_| invalid())?;
    for (root, host) in &group.roots {
        // Records on a newly enrolled host postdate the request. Do not
        // erase a returning player's progress on an unrelated volume.
        let assigned = |job: &Erasure| {
            job.network == network && (job.hosts.is_empty() || job.hosts.contains(host))
        };
        let jobs: Vec<_> = jobs.iter().filter(|(_, job)| assigned(job)).collect();
        let requests: Vec<_> = jobs
            .iter()
            .filter(|(_, job)| !job.staged)
            .map(|(_, job)| job)
            .collect();
        if !sweep && jobs.is_empty() {
            continue;
        }
        let mut scan = Scan {
            erasure_only: !sweep,
            ..Scan::default()
        };
        if sweep {
            scan.partials(root, limits.now, true)?;
        }
        scan.commands(root, limits.now, None, Some(&requests))?;
        scan.buffers(root, limits, None, Some(&requests))?;
        scan.rounds(root, limits, network, &fences, None, true)?;
        if !jobs.is_empty() && scan.blocked {
            return Err(invalid());
        }
        if jobs.is_empty()
            || (!exists(&root.join("world"), true)?
                && !exists(&root.join("data"), true)?
                && !player_files::has_scratch(root).map_err(|_| invalid())?
                && !player_files::has_live_reports(root).map_err(|_| invalid())?
                && !player_files::has_kept(root).map_err(|_| invalid())?)
        {
            continue;
        }
        let dir = root.join(PENDING);
        if !exists(&dir, true)? {
            fs::create_dir(&dir)?;
            #[cfg(unix)]
            File::open(root)?.sync_all()?;
        }
        let _guard = journal_lock(&dir)?;
        for (id, job) in &jobs {
            let path = dir.join(format!("{id}.json"));
            // Staging is not an acknowledgment. A lost journal needs a new
            // selector even on later passes. Preserve a durable null receipt.
            if !exists(&path, false)? {
                player_files::publish(&path, &serde_json::to_vec(&job.who)?, None)
                    .map_err(|_| invalid())?;
            } else if serde_json::from_slice::<Option<Selector>>(&read(&path, 512)?)?
                .is_some_and(|who| who != job.who)
            {
                return Err(invalid());
            }
            receipts.insert(path);
        }
    }
    Ok(receipts)
}

/// Retry after drain or a disk error. Only acknowledge jobs that have finished
/// in every world. A null receipt bridges a crash between the last file change
/// and the store commit, so a returning player's new save cannot be erased.
fn collect(
    group: &roots::Group,
    now: Timestamp,
    jobs: &[(BlobId, Erasure)],
    mut receipts: HashSet<PathBuf>,
    sweep: bool,
) -> io::Result<HashSet<BlobId>> {
    let mut pending = HashSet::new();
    for root in group.roots.keys() {
        let dir = root.join(PENDING);
        if !exists(&dir, true)? {
            if sweep {
                player_files::clean(root, &[], now).map_err(|_| invalid())?;
            }
            continue;
        }
        let _guard = journal_lock(&dir)?;
        apply_pending(root, now, sweep)?;
        for path in json_files(&dir)? {
            receipts.remove(&path);
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<BlobId>().ok())
                .ok_or_else(invalid)?;
            if serde_json::from_slice::<Option<Selector>>(&read(&path, 512)?)?.is_some() {
                pending.insert(id);
            } else if !jobs.iter().any(|(job, _)| *job == id) {
                remove(&path)?;
            }
        }
    }
    // Missing between delivery and inspection. Retry the affected network.
    if !receipts.is_empty() {
        return Err(invalid());
    }
    Ok(pending)
}

/// Leases and results of one collection. Keep this value through the
/// acknowledgment transaction so a stopped agent cannot start in between.
pub struct Delivery {
    inventory: Inventory,
    checked: Option<Inventory>,
    /// Requests still waiting for a writer to drain.
    pub pending: HashSet<BlobId>,
    /// Requests not delivered because their original storage is unavailable.
    pub deferred: HashSet<BlobId>,
    /// Native restrictions that still require review.
    pub active: HashMap<BlobId, (NetworkId, Option<Timestamp>)>,
    /// Networks with complete surveys under unchanged enrollment and leases.
    pub surveyed: HashSet<NetworkId>,
}

impl Delivery {
    /// Reopen the mount points outside the writer, keeping both sets of leases
    /// through the acknowledgment. A moved mount must not count as a receipt.
    pub fn refresh(&mut self, tx: &Snapshot, jobs: &[(BlobId, Erasure)]) -> io::Result<()> {
        let current = Inventory::open(tx, tx.data_dir(), None)?;
        let blocked = uncovered(&current, jobs);
        self.deferred.extend(
            jobs.iter()
                .filter_map(|(id, job)| blocked.contains(&job.network).then_some(*id)),
        );
        self.checked = Some(current);
        Ok(())
    }

    /// Fence a concurrent enrollment change without touching any host.
    pub fn verify(&mut self, tx: &WriteTx, jobs: &[(BlobId, Erasure)]) -> io::Result<bool> {
        let current = self.checked.as_ref().ok_or_else(invalid)?;
        let mut complete = self.inventory.unchanged(current);
        self.surveyed.clear();
        let blocked: HashSet<_> = jobs
            .iter()
            .filter_map(|(id, job)| self.deferred.contains(id).then_some(job.network))
            .collect();
        for (&network, group) in &current.groups {
            if !current.current(tx, network)? {
                complete = false;
                self.deferred.extend(
                    jobs.iter()
                        .filter_map(|(id, job)| (job.network == network).then_some(*id)),
                );
            } else if !blocked.contains(&network)
                && group.complete()
                && self
                    .inventory
                    .groups
                    .get(&network)
                    .is_some_and(roots::Group::complete)
                && self.inventory.binding(network)? == current.binding(network)?
            {
                self.surveyed.insert(network);
            }
        }
        Ok(self.deferred.is_empty() && complete)
    }

    /// Missing or damaged files delayed a request or a regular sweep.
    pub fn interrupted(&self) -> bool {
        !self.deferred.is_empty() || self.inventory.groups.values().any(|group| group.failed)
    }
}

fn uncovered(inventory: &Inventory, jobs: &[(BlobId, Erasure)]) -> HashSet<NetworkId> {
    jobs.iter()
        .filter_map(|(_, job)| (!inventory.covers(job)).then_some(job.network))
        .collect()
}

/// Collect eligible files outside the store writer. Missing installations
/// block acknowledgments for committed erasures, even after a restart.
pub fn deliver(store: &Store, limits: Limits, jobs: &[(BlobId, Erasure)]) -> io::Result<Delivery> {
    deliver_with(store, limits, jobs, true)
}

/// Finish only pending erasures. The first retention sweep after recovery
/// waits for staff to review any extensions to preservation deadlines.
pub fn deliver_erasures(
    store: &Store,
    limits: Limits,
    jobs: &[(BlobId, Erasure)],
) -> io::Result<Delivery> {
    deliver_with(store, limits, jobs, false)
}

fn deliver_with(
    store: &Store,
    limits: Limits,
    jobs: &[(BlobId, Erasure)],
    sweep: bool,
) -> io::Result<Delivery> {
    let mut inventory = store
        .read(|tx| Ok(Inventory::open(tx, store.data_dir(), None)?))
        .map_err(|_| invalid())?;
    // A disconnected or damaged volume must not prevent unrelated networks
    // from finishing their own requests. Never acknowledge only part of a
    // network. The original receipts make a retry after partial staging safe.
    let mut blocked = uncovered(&inventory, jobs);
    let mut active = HashMap::new();
    let mut pending = HashSet::new();
    for (&network, group) in &mut inventory.groups {
        if group.failed || blocked.contains(&network) {
            continue;
        }
        if !sweep && !jobs.iter().any(|(_, job)| job.network == network) {
            continue;
        }
        let result = stage(network, group, store, limits, jobs, sweep)
            .and_then(|receipts| collect(group, limits.now, jobs, receipts, sweep));
        match result {
            Ok(ids) => pending.extend(ids),
            Err(_) => group.failed = true,
        }
        match held_bans(network, group, limits.now) {
            Ok(held) => active.extend(held.into_iter().map(|(key, until)| (key, (network, until)))),
            Err(_) => group.failed = true,
        }
        if group.failed {
            blocked.insert(network);
        }
    }
    let deferred = jobs
        .iter()
        .filter_map(|(id, job)| blocked.contains(&job.network).then_some(*id))
        .collect();
    Ok(Delivery {
        inventory,
        checked: None,
        surveyed: HashSet::new(),
        pending,
        deferred,
        active,
    })
}

fn journal_lock(dir: &Path) -> io::Result<File> {
    let path = dir.join(".lock");
    exists(&path, false)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.lock()?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(player_files::temporary_name)
            && exists(&entry.path(), false)?
        {
            remove(&entry.path())?;
        }
    }
    Ok(file)
}

/// Check only the handoff journal before launching a replacement. A repeated
/// launch request for an already active process needs no new writer lease.
pub fn before_start(root: &Path, now: Timestamp) -> io::Result<bool> {
    if !exists(root, true)? || !exists(&root.join(PENDING), true)? {
        return Ok(true);
    }
    let _guard = journal_lock(&root.join(PENDING))?;
    apply_pending(root, now, false)
}

/// A new generation must finish deferred erasures before loading a world.
/// A busy writer returns false and keeps every marker intact.
fn apply_pending(root: &Path, now: Timestamp, sweep: bool) -> io::Result<bool> {
    if !exists(root, true)? {
        return Ok(true);
    }
    let dir = root.join(PENDING);
    let mut paths = Vec::new();
    let mut selectors = Vec::new();
    for path in json_files(&dir)? {
        if let Some(selector) = serde_json::from_slice::<Option<Selector>>(&read(&path, 512)?)? {
            paths.push(path);
            selectors.push(selector);
        }
    }
    if selectors.is_empty() && !sweep {
        return Ok(true);
    }
    let clean = if sweep {
        player_files::clean(root, &selectors, now)
    } else {
        player_files::erase_only(root, &selectors)
    };
    if !clean.map_err(|_| invalid())? {
        return Ok(false);
    }
    for path in &paths {
        player_files::publish(path, b"null", None).map_err(|_| invalid())?;
    }
    Ok(true)
}
