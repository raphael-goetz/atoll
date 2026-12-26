//! Data owned by the integrated node and its build host. The server and the
//! control process never write the world concurrently. A committed deletion
//! is handed off by stable ID and consumed after drain or before the next
//! generation loads the world.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use atoll_store::{BlobId, Snapshot, Storage, Store};
use atoll_types::{InstanceId, NetworkId, NodeId, PlayerId, Timestamp};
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
}

impl Erasure {
    /// Capture the verified game identity without retaining a raw UUID.
    pub fn new(network: NetworkId, player: PlayerId) -> Self {
        Self {
            network,
            who: Selector::new(network, player),
        }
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

// Never derive a path from a request, a manifest in a world or a UUID. The
// node establishes this installation binding before creating its instances.
fn instances(data: &Path) -> io::Result<Option<(NetworkId, Vec<PathBuf>)>> {
    let node = data.join("node");
    let identity = node.join("identity.json");
    if !exists(&node, true)? || !exists(&identity, false)? {
        return Ok(None);
    }
    let (_, network, _, environment): (String, NetworkId, NodeId, String) =
        serde_json::from_slice(&read(&identity, 4096)?)?;
    if environment.is_empty()
        || !environment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(invalid());
    }
    let mut result = Vec::new();
    let env = node.join(environment);
    let assigned = env.join("instances");
    if exists(&env, true)? && exists(&assigned, true)? {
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
            let root = folder.join("data");
            if exists(&root, true)? {
                result.push(root);
            }
            // Disposable worlds can remain in the preceding generation.
            for attempt in fs::read_dir(&folder)? {
                let attempt = attempt?;
                if attempt
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.parse::<u64>().is_ok())
                    && exists(&attempt.path(), true)?
                    && exists(&attempt.path().join("world"), true)?
                {
                    result.push(attempt.path());
                }
            }
        }
    }
    // 'atoll up' hosts the build sessions of this same network. Temporary
    // sessions disappear on close, but a failed last save keeps its files.
    let build = data.join("build");
    if exists(&build, true)? {
        for entry in fs::read_dir(build)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|s| s.starts_with("build-"))
                && exists(&entry.path(), true)?
            {
                let root = entry.path().join("instance");
                if exists(&root, true)? {
                    result.push(root);
                }
            }
        }
    }
    result.sort_unstable();
    Ok(Some((network, result)))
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
            if path.extension().is_some_and(|ext| ext == "json") && exists(&path, false)? {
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
    found: bool,
    rows: Vec<Value>,
    expired: usize,
}

impl Scan {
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
            let due = click.as_ref().is_none_or(|c| {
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
            let due = file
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
                let bytes = if metadata.len() > RESULTS_REPORT_BYTES as u64 {
                    Vec::new()
                } else {
                    match read(&path, RESULTS_REPORT_BYTES) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        result => result?,
                    }
                };
                let record = serde_json::from_slice::<GameRecord>(&bytes).ok();
                let due = record.as_ref().is_some_and(|r| fences.expired(r))
                    || record
                        .as_ref()
                        .and_then(|r| r.sealed_at)
                        .map_or(modified <= cutoff, |at| at <= limits.results_after);
                self.expired += usize::from(due);
                if due && purge {
                    remove(&path)?;
                    continue;
                }
                let Some(mut record) = record else {
                    // A malformed refused payload cannot be safely attributed
                    // to a specific player. Expire it by its file timestamp.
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

/// Read only this network's saved state, including in-progress server files.
pub fn inspect(
    tx: &Snapshot,
    who: &Subject<'_>,
    limits: Limits,
    export: bool,
) -> io::Result<(bool, Vec<Value>)> {
    let mut scan = Scan::default();
    if let Some((network, roots)) = instances(tx.data_dir())?
        && network == who.network
    {
        let selector = Selector::new(network, who.player);
        let fences = Fences::load(tx, network).map_err(|_| invalid())?;
        for root in roots {
            let (found, rows) = player_files::inspect(&root, selector, limits.now, export)
                .map_err(|_| invalid())?;
            scan.found |= found;
            scan.rows.extend(rows);
            scan.buffers(&root, limits, Some(who), None)?;
            scan.rounds(&root, limits, network, &fences, Some(who), false)?;
        }
    }
    Ok((scan.found, scan.rows))
}

/// Count the expired click files, queue snapshots and outbox records.
pub fn preview(tx: &Snapshot, limits: Limits) -> io::Result<usize> {
    let mut scan = Scan::default();
    if let Some((network, roots)) = instances(tx.data_dir())? {
        let fences = Fences::load(tx, network).map_err(|_| invalid())?;
        for root in roots {
            scan.buffers(&root, limits, None, None)?;
            scan.rounds(&root, limits, network, &fences, None, false)?;
        }
    }
    Ok(scan.expired)
}

/// Deliver only committed work, in a namespace hidden from workspace reads.
/// A crash before the database acknowledgment repeats the same file names.
pub fn stage(store: &Store, limits: Limits, jobs: &[(BlobId, Erasure)]) -> io::Result<()> {
    if let Some((network, roots)) = instances(store.data_dir())? {
        let fences = store
            .read(|tx| Fences::load(tx, network))
            .map_err(|_| invalid())?;
        let jobs: Vec<_> = jobs
            .iter()
            .filter(|(_, job)| job.network == network)
            .collect();
        let requests: Vec<_> = jobs.iter().map(|(_, job)| job).collect();
        for root in roots {
            let mut scan = Scan::default();
            scan.buffers(&root, limits, None, Some(&requests))?;
            scan.rounds(&root, limits, network, &fences, None, true)?;
            if jobs.is_empty()
                || (!exists(&root.join("world"), true)? && !exists(&root.join("data"), true)?)
            {
                continue;
            }
            let dir = root.join(PENDING);
            if !exists(&dir, true)? {
                fs::create_dir(&dir)?;
                #[cfg(unix)]
                File::open(&root)?.sync_all()?;
            }
            for (id, job) in &jobs {
                let path = dir.join(format!("{id}.json"));
                if !exists(&path, false)? {
                    player_files::publish(&path, &serde_json::to_vec(&job.who)?, None)
                        .map_err(|_| invalid())?;
                }
            }
        }
    }
    Ok(())
}

/// Run after the store has acknowledged delivery. Repeat every sweep so a
/// world that was locked or had a disk error is tried again after recovery.
pub fn collect(data: &Path, now: Timestamp) -> io::Result<()> {
    if let Some((_, roots)) = instances(data)? {
        for root in roots {
            apply_pending(&root, now)?;
        }
    }
    Ok(())
}

/// Check only the handoff journal before launching a replacement. A repeated
/// launch request for an already active process needs no new writer lease.
pub fn before_start(root: &Path, now: Timestamp) -> io::Result<bool> {
    if !exists(root, true)? || !exists(&root.join(PENDING), true)? {
        return Ok(true);
    }
    if json_files(&root.join(PENDING))?.is_empty() {
        return Ok(true);
    }
    apply_pending(root, now)
}

/// A new generation must finish deferred erasures before loading a world.
/// A busy writer returns false and keeps every marker intact.
fn apply_pending(root: &Path, now: Timestamp) -> io::Result<bool> {
    if !exists(root, true)? {
        return Ok(true);
    }
    let dir = root.join(PENDING);
    let paths = json_files(&dir)?;
    let mut selectors = Vec::new();
    for path in &paths {
        selectors.push(serde_json::from_slice(&read(path, 512)?)?);
    }
    if !player_files::clean(root, &selectors, now).map_err(|_| invalid())? {
        return Ok(false);
    }
    for path in &paths {
        remove(path)?;
    }
    #[cfg(unix)]
    if !paths.is_empty() {
        File::open(dir)?.sync_all()?;
    }
    Ok(true)
}
