//! Data owned by the integrated node and its build host. The server and the
//! control process never write the world concurrently. A committed deletion
//! is handed off by stable ID and consumed after drain or before the next
//! generation loads the world.

mod console;

pub use atoll_world::player_files::live_report;
pub use console::pending_commands;

use std::{
    collections::{HashMap, HashSet},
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
    #[serde(default)]
    staged: bool,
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
            arguments: Vec::new(),
        }
    }

    /// Is there any local state to deliver to? Check the installation binding
    /// before scheduling work, including worlds of currently running servers.
    pub fn applies_to(&self, data: &Path) -> io::Result<bool> {
        Ok(instances(data)?
            .is_some_and(|(network, roots)| self.network == network && !roots.is_empty()))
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

// Never derive a path from a request, a manifest in a world or a UUID. The
// node establishes this installation binding before creating its instances.
fn instances(data: &Path) -> io::Result<Option<(NetworkId, Vec<PathBuf>)>> {
    let node = data.join("node");
    let identity = node.join("identity.json");
    if !exists(&node, true)? {
        return Ok(None);
    }
    if !exists(&identity, false)? {
        for entry in fs::read_dir(node)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && exists(&entry.path().join("instances"), true)? {
                return Err(invalid());
            }
        }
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
                    && (exists(&attempt.path().join("world"), true)?
                        || exists(&attempt.path().join("console"), true)?
                        || player_files::has_live_reports(&attempt.path())
                            .map_err(|_| invalid())?)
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
                    // to a specific player. Expire it by its file timestamp,
                    // but do not claim a complete scan or erasure before then.
                    self.blocked |= !due;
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
    who: &crate::console_privacy::Subject<'_>,
    limits: Limits,
    export: bool,
) -> io::Result<(bool, Vec<Value>)> {
    let mut scan = Scan::default();
    if let Some((network, roots)) = instances(tx.data_dir())?
        && network == who.network
    {
        let selector = Selector::new(network, who.player);
        let player = Subject {
            network,
            player: who.player,
            names: who.names,
        };
        let fences = Fences::load(tx, network).map_err(|_| invalid())?;
        for root in roots {
            let (found, rows) = player_files::inspect(&root, selector, limits.now, export)
                .map_err(|_| invalid())?;
            scan.found |= found;
            scan.rows.extend(rows);
            scan.commands(&root, limits.now, Some(who), None)?;
            scan.buffers(&root, limits, Some(&player), None)?;
            scan.rounds(&root, limits, network, &fences, Some(&player), false)?;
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
    if let Some((network, roots)) = instances(tx.data_dir())? {
        let fences = Fences::load(tx, network).map_err(|_| invalid())?;
        for root in roots {
            scan.partials(&root, limits.now, false)?;
            scan.commands(&root, limits.now, None, None)?;
            scan.expired +=
                player_files::expired_lists(&root, limits.now).map_err(|_| invalid())?;
            scan.buffers(&root, limits, None, None)?;
            scan.rounds(&root, limits, network, &fences, None, false)?;
        }
    }
    Ok(scan.expired)
}

/// Active native restrictions preserved through an erasure. Only opaque
/// review keys and deadlines cross the server file boundary.
pub fn held_bans(data: &Path, now: Timestamp) -> io::Result<HashMap<BlobId, Option<Timestamp>>> {
    let mut active = HashMap::new();
    if let Some((network, roots)) = instances(data)? {
        for root in roots {
            active.extend(player_files::held_bans(&root, network, now).map_err(|_| invalid())?);
        }
    }
    Ok(active)
}

/// Deliver only committed work, in a namespace hidden from workspace reads.
/// A crash before the database acknowledgment repeats the same file names.
pub fn stage(store: &Store, limits: Limits, jobs: &[(BlobId, Erasure)]) -> io::Result<()> {
    if let Some((network, roots)) = instances(store.data_dir())? {
        if jobs.iter().any(|(_, job)| job.network != network) {
            return Err(invalid());
        }
        let fences = store
            .read(|tx| Fences::load(tx, network))
            .map_err(|_| invalid())?;
        let erasing = !jobs.is_empty();
        let jobs: Vec<_> = jobs.iter().filter(|(_, job)| !job.staged).collect();
        let requests: Vec<_> = jobs.iter().map(|(_, job)| job).collect();
        let mut scan = Scan::default();
        for root in roots {
            scan.partials(&root, limits.now, true)?;
            scan.commands(&root, limits.now, None, Some(&requests))?;
            scan.buffers(&root, limits, None, Some(&requests))?;
            scan.rounds(&root, limits, network, &fences, None, true)?;
            if jobs.is_empty()
                || (!exists(&root.join("world"), true)?
                    && !exists(&root.join("data"), true)?
                    && !player_files::has_scratch(&root).map_err(|_| invalid())?
                    && !player_files::has_live_reports(&root).map_err(|_| invalid())?)
            {
                continue;
            }
            let dir = root.join(PENDING);
            if !exists(&dir, true)? {
                fs::create_dir(&dir)?;
                #[cfg(unix)]
                File::open(&root)?.sync_all()?;
            }
            let _guard = journal_lock(&dir)?;
            for (id, job) in &jobs {
                let path = dir.join(format!("{id}.json"));
                if !exists(&path, false)? {
                    player_files::publish(&path, &serde_json::to_vec(&job.who)?, None)
                        .map_err(|_| invalid())?;
                }
            }
        }
        if erasing && scan.blocked {
            return Err(invalid());
        }
    } else if !jobs.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

/// Retry after drain or a disk error. Only acknowledge jobs that have finished
/// in every world. A null receipt bridges a crash between the last file change
/// and the store commit, so a returning player's new save cannot be erased.
pub fn collect(
    data: &Path,
    now: Timestamp,
    jobs: &[(BlobId, Erasure)],
) -> io::Result<HashSet<BlobId>> {
    let mut pending = HashSet::new();
    if let Some((_, roots)) = instances(data)? {
        for root in roots {
            let dir = root.join(PENDING);
            if !exists(&dir, true)? {
                player_files::clean(&root, &[], now).map_err(|_| invalid())?;
                continue;
            }
            let _guard = journal_lock(&dir)?;
            apply_pending(&root, now, true)?;
            for path in json_files(&dir)? {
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
    } else if !jobs.is_empty() {
        return Err(invalid());
    }
    Ok(pending)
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
    if !player_files::clean(root, &selectors, now).map_err(|_| invalid())? {
        return Ok(false);
    }
    for path in &paths {
        player_files::publish(path, b"null", None).map_err(|_| invalid())?;
    }
    Ok(true)
}
