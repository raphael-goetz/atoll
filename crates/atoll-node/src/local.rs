//! Durable ownership precedes spawn. Only confirmed exits release ownership.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::SystemTime,
};

use atoll_control::{Intent, Phase, ServiceSecrets, Work};
use atoll_types::{InstanceId, Timestamp};
use serde::Serialize;

use crate::{
    Config, Error, Orphan,
    monitor::{self, Launch, Status, Survivor},
    runtime,
};

type Key = (InstanceId, u64);

#[derive(Default)]
pub(super) struct Stopping {
    pub drained: bool,
    pub saving: bool,
    pub exit: Option<String>,
    pub outcome: Option<atoll_control::RuntimeOutcome>,
    pub orphan: Option<Survivor>,
}

pub(super) struct Processes {
    pub(super) root: PathBuf,
    active: BTreeSet<Key>,
    // Data and sealed results survive the process and are shared across
    // generations. Remember just the latest launch per instance.
    result_sources: BTreeMap<InstanceId, u64>,
    // A restore can discard every numbered launch but keep sealed rounds.
    pending_results: BTreeMap<InstanceId, PathBuf>,
    helpers: BTreeMap<Key, Child>,
    retiring: bool,
    cursor: u64,
    /// Whether the records come from a backup and were not matched with the
    /// assignments yet. See [`Processes::reconcile`].
    pub(super) restored: bool,
}

/// Written by a restore, next to the instance directories.
const RESTORED: &str = "restored";

pub(super) fn publish(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, value)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    File::open(parent)?.sync_all()
}

impl Processes {
    pub(super) fn open(dir: &Path, control: &str, config: &Config) -> Result<(Self, File), Error> {
        let dir = dir.canonicalize()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if dir.metadata()?.permissions().mode() & 0o077 != 0 {
                return Err(Error::Config);
            }
        }
        let lease = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("agent.lock"))?;
        lease.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Error(e) => Error::Local(e),
        })?;
        let binding = dir.join("identity.json");
        let identity = (
            control,
            config.network_id,
            config.node_id,
            &config.environment,
        );
        if binding.try_exists()? {
            if fs::read(binding)? != serde_json::to_vec(&identity).map_err(|_| Error::Config)? {
                return Err(Error::Config);
            }
        } else {
            publish(&binding, &identity)?;
        }
        let root = dir.join(&config.environment);
        let checkpoint = root.join("cursor.json");
        let cursor = if checkpoint.try_exists()? {
            serde_json::from_slice(&fs::read(checkpoint)?).map_err(|_| Error::Assignment)?
        } else {
            0
        };
        fs::create_dir_all(root.join("instances"))?;
        let mut active = BTreeSet::new();
        let mut result_sources = BTreeMap::new();
        for (key, directory) in generations(&root)? {
            if directory.join("launch.json").try_exists()? {
                let latest = result_sources.entry(key.0).or_insert(key.1);
                *latest = (*latest).max(key.1);
                if monitor::status(&directory)?.is_none_or(|status| status.exit.is_none()) {
                    active.insert(key);
                }
            } else {
                // A crash may have left an incomplete transfer. The agent
                // owns the data directory exclusively and can stage it anew.
                discard_unclaimed(&directory)?;
            }
            atoll_control::server_privacy::pending_commands(
                &directory,
                SystemTime::now(),
                !active.contains(&key),
            )?;
        }
        let mut pending_results = BTreeMap::new();
        for entry in fs::read_dir(root.join("instances"))? {
            let entry = entry?;
            let Ok(id) = entry.file_name().to_string_lossy().parse::<InstanceId>() else {
                continue;
            };
            let dir = entry.path().join("data/results");
            // Retry unreadable directories during normal delivery, too.
            if dir.try_exists().unwrap_or(true) {
                pending_results.insert(id, dir);
            }
        }
        let restored = root.join(RESTORED).try_exists()?;
        Ok((
            Self {
                root,
                active,
                result_sources,
                pending_results,
                helpers: BTreeMap::new(),
                retiring: false,
                cursor,
                restored,
            },
            lease,
        ))
    }

    pub(super) fn last_cursor(&self) -> u64 {
        self.cursor
    }

    pub(super) fn checkpoint(&mut self, generation: u64) -> io::Result<()> {
        if self.cursor != generation {
            publish(&self.root.join("cursor.json"), &generation)?;
            self.cursor = generation;
        }
        Ok(())
    }

    pub(super) fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    fn path(&self, (id, generation): Key) -> PathBuf {
        self.root
            .join("instances")
            .join(id.to_string())
            .join(generation.to_string())
    }

    pub(super) fn directory(&self, work: &Work) -> PathBuf {
        self.path((work.assignment.id, work.assignment.generation))
    }

    pub(super) fn result_outboxes(&self) -> Vec<crate::outbox::Outbox> {
        self.result_sources
            .iter()
            .map(|(&instance, &generation)| crate::outbox::Outbox {
                instance,
                generation: Some(generation),
                dir: crate::artifacts::data_dir(&self.path((instance, generation))).join("results"),
            })
            .chain(
                self.pending_results
                    .iter()
                    .filter(|(id, _)| !self.result_sources.contains_key(*id))
                    .map(|(&instance, dir)| crate::outbox::Outbox {
                        instance,
                        generation: None,
                        dir: dir.clone(),
                    }),
            )
            .collect()
    }

    pub(super) fn status(&self, work: &Work) -> Result<Option<Status>, Error> {
        let directory = self.directory(work);
        let a = &work.assignment;
        let mut status = monitor::status(&directory)?;
        if let Some(s) = &mut status {
            let launch: Launch =
                serde_json::from_reader(File::open(directory.join("launch.json"))?)
                    .map_err(|_| Error::Assignment)?;
            if s.instance != a.id
                || s.generation != a.generation
                || launch.instance != a.id
                || launch.generation != a.generation
                || launch.port != a.port
                || launch.startup != work.manifest.resources.startup
                || launch.steady != work.manifest.resources.steady
                || launch.secret_names != work.manifest.secrets
            {
                return Err(Error::Assignment);
            }
            if let Some(mut required) = launch.requirements {
                let mut expected = atoll_control::RuntimeRequirements::from(&work.manifest);
                // The monitor fences every live pin on the original authenticated
                // stream. All other launch requirements remain immutable.
                if let (Some(_), Some(release)) = (required.release, work.manifest.content_release)
                {
                    required.release = Some(release);
                    // A starting process has no capabilities yet. Keep
                    // supervising it and reject an unsupported switch on
                    // this generation's heartbeat once it can answer.
                    if let Some(r) = &mut s.runtime
                        && r.phase.accepting()
                        && r.release != Some(release)
                        && !r.capabilities.contains(atoll_control::RELOAD_CAPABILITY)
                    {
                        r.reload_failure = Some(atoll_control::ReloadFailure {
                            release,
                            message: "This server cannot apply content updates in play.".into(),
                        });
                    }
                }
                // An old monitor has no development bit. Keep supervising
                // existing sessions without granting new debug commands.
                // Outside dev only a withdrawal can pass this check.
                if !required.development
                    && work.dev_command.is_none()
                    && (a.intent != Intent::Run || work.environment == "dev")
                {
                    expected.development = false;
                }
                if required != expected {
                    return Err(Error::Assignment);
                }
                // The bundled dedicated runtime has no independent game
                // phase. Its exclusive lease controls access until the last
                // arrival. Keep the phase stable across the first connection.
                if work.manifest.runtime_digest == atoll_store::BlobId::digest(crate::LOCAL_RUNTIME)
                    && matches!(work.manifest.distro.as_str(), "game" | "minigame")
                    && work.manifest.capacity.exclusive_rounds == 1
                    && work.manifest.game.is_none()
                    && let Some(report) = &mut s.runtime
                    && report.phase.accepting()
                    && report.arena.is_none()
                    && report.game_phase.is_none()
                {
                    report.game_phase = Some("waiting".into());
                }
            } else {
                // Retain ownership of pre-link children for orderly retirement.
                // Their log-based readiness and unverified saves cannot resume.
                s.ready = false;
                s.runtime = None;
                if s.exit.as_deref() == Some("graceful_stop") {
                    s.exit = Some("unconfirmed_stop".into());
                }
            }
        }
        Ok(status)
    }

    pub(super) fn start(
        &mut self,
        work: &Work,
        executable: PathBuf,
        config: &Config,
        secrets: ServiceSecrets,
    ) -> Result<(), Error> {
        if !runtime::complete(&work.manifest.secrets, &secrets) {
            return Err(Error::Assignment);
        }
        let key = (work.assignment.id, work.assignment.generation);
        let directory = self.path(key);
        // A fenced erasure can arrive while a server is saving. Reconcile
        // that final save before a replacement can load it.
        let data = crate::artifacts::data_dir(&directory);
        if !atoll_control::server_privacy::before_start(&data, Timestamp::now())? {
            return Err(Error::Busy);
        }
        self.prune(key)?;
        let launch = launch(work, executable, config);
        let record = directory.join("launch.json");
        if !record.try_exists()? {
            crate::live::retire_reports(&data, key, true)?;
            publish(&record, &launch)?;
        } else {
            let recorded: Launch =
                serde_json::from_reader(File::open(record)?).map_err(|_| Error::Assignment)?;
            if !recorded.repeats(&launch) {
                // An interrupted bundled start may name the previous archive.
                // Fence the old helper and let control issue a new generation.
                if work.manifest.runtime_digest == atoll_store::BlobId::digest(crate::LOCAL_RUNTIME)
                    && recorded.repeats(&Launch {
                        executable: recorded.executable.clone(),
                        ..launch
                    })
                {
                    monitor::recover_handoff(&directory)?;
                    return Ok(());
                }
                return Err(Error::Assignment);
            }
        }
        self.active.insert(key);
        if work.manifest.game.is_some() {
            self.result_sources.insert(key.0, key.1);
        }
        self.ensure_monitor(key, secrets)?;
        Ok(())
    }

    /// Called only after the staging task has stopped touching this directory.
    pub(super) fn discard_staging(&self, key: Key) -> Result<(), Error> {
        if !self.active.contains(&key) && !self.helpers.contains_key(&key) {
            discard_unclaimed(&self.path(key))?;
        }
        Ok(())
    }

    // Keep the preceding generation for diagnosis. Only remove known
    // terminal attempts. Persistent instance state lives in a sibling directory.
    fn prune(&self, (id, generation): Key) -> Result<(), Error> {
        let root = self.root.join("instances").join(id.to_string());
        for item in fs::read_dir(root)? {
            let item = item?;
            let Ok(old) = item.file_name().to_string_lossy().parse::<u64>() else {
                continue;
            };
            if old.saturating_add(1) >= generation || !item.file_type()?.is_dir() {
                continue;
            }
            if let Some(status) = monitor::status(&item.path())?
                && status.instance == id
                && status.generation == old
                && status.exit.is_some()
            {
                fs::remove_dir_all(item.path())?;
            }
        }
        Ok(())
    }

    pub(super) fn handing_off(&self, work: &Work) -> io::Result<bool> {
        let key = (work.assignment.id, work.assignment.generation);
        if self.helpers.contains_key(&key) {
            return Ok(true);
        }
        // The helper handle does not survive an agent restart. Its input
        // pipe may already contain the generation's credentials.
        if self.active.contains(&key) && !work.manifest.secrets.is_empty() {
            monitor::recover_handoff(&self.path(key))?;
            return Ok(true);
        }
        Ok(false)
    }

    fn ensure_monitor(&mut self, key: Key, secrets: ServiceSecrets) -> io::Result<()> {
        if self.helpers.contains_key(&key) {
            return Ok(());
        }
        let input = if secrets.is_empty() {
            Stdio::null()
        } else {
            Stdio::from(runtime::start_pipe(&secrets)?)
        };
        let mut command = Command::new(std::env::current_exe()?);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command
            .env_clear()
            .env("TOKIO_WORKER_THREADS", "1")
            .args(["node", "supervise", "--directory"])
            .arg(self.path(key))
            .stdin(input)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = monitor::spawn(&mut command, None)?;
        self.helpers.insert(key, child);
        Ok(())
    }

    pub(super) fn reap(&mut self) -> io::Result<()> {
        let mut finished = Vec::new();
        for (key, child) in &mut self.helpers {
            if child.try_wait()?.is_some() {
                finished.push(*key);
            }
        }
        for key in finished {
            self.helpers.remove(&key);
        }
        // After reconciliation a directory without a launch has no writer.
        // Forget it only on a confirmed empty listing. A failed read retries.
        if !self.restored {
            self.pending_results.retain(|id, dir| {
                self.result_sources.contains_key(id)
                    || !matches!(
                        crate::outbox::in_directory(dir, |path| Ok(fs::read_dir(path)?
                            .next()
                            .is_none())),
                        Ok(true)
                    )
            });
        }
        Ok(())
    }

    pub(super) fn reaped(&self) -> bool {
        self.helpers.is_empty()
    }

    fn request_stop(&mut self, key: Key, claimed: bool) -> io::Result<()> {
        let stop = self.path(key).join("stop");
        if !stop.try_exists()? {
            File::create_new(stop)?.sync_all()?;
        }
        if !claimed {
            // Complete an interrupted handoff. The monitor sees stop before spawn.
            self.ensure_monitor(key, ServiceSecrets::new())?;
        }
        Ok(())
    }

    pub(super) fn stop(&mut self, work: &Work) -> Result<Stopping, Error> {
        let key = (work.assignment.id, work.assignment.generation);
        let status = self.status(work)?;
        if status.is_none() && !self.active.contains(&key) {
            return if matches!(work.phase, Phase::Assigned | Phase::Preparing) {
                Ok(Stopping {
                    exit: Some("cancelled".into()),
                    ..Stopping::default()
                })
            } else {
                Err(Error::Assignment)
            };
        }
        if status.as_ref().is_some_and(|s| s.exit.is_some()) {
            atoll_control::server_privacy::pending_commands(
                &self.path(key),
                SystemTime::now(),
                true,
            )?;
            crate::live::retire(&crate::artifacts::data_dir(&self.path(key)), key)?;
            self.active.remove(&key);
        } else {
            self.request_stop(key, status.is_some())?;
        }
        Ok(status.map_or_else(Stopping::default, |s| Stopping {
            drained: s.drained,
            saving: s.saving,
            exit: s.exit,
            outcome: s.runtime.and_then(|r| r.outcome),
            orphan: s.orphan,
        }))
    }

    /// Match the records of a restored directory with the assignments, once.
    ///
    /// The backup read them after its store snapshot, so they can be ahead of
    /// what control knows. Control then assigns the same generation again, on
    /// another port or with another revision, and an instance that it calls
    /// started can have lost its record to later restarts. In any other
    /// directory both are signs of a double assignment and stay refused.
    /// Here only a process that may still run keeps its record, and nothing
    /// new starts until it has ended.
    ///
    /// A server that control wants to run can have ended for any reason after
    /// the snapshot. Control never heard of it, and to the restored network
    /// it was lost like all others.
    /// Return whether the marker can go once the node has sent its reports.
    pub(super) fn reconcile(
        &mut self,
        assignments: &[Work],
        config: &Config,
    ) -> Result<bool, Error> {
        if !self.restored {
            return Ok(false);
        }
        let begun = |work: &&Work| !matches!(work.phase, Phase::Assigned | Phase::Preparing);
        let started: BTreeSet<_> = assignments
            .iter()
            .filter(begun)
            .map(|w| (w.assignment.id, w.assignment.generation))
            .collect();
        let mut settled = true;
        for (key, directory) in generations(&self.root)? {
            match monitor::status(&directory)? {
                Some(status) if status.exit.is_none() => settled = false,
                Some(_) if started.contains(&key) => {}
                _ => {
                    fs::remove_dir_all(&directory)?;
                    self.active.remove(&key);
                }
            }
        }
        for work in assignments.iter().filter(begun) {
            let directory = self.directory(work);
            let record = directory.join("launch.json");
            if !record.try_exists()? {
                // Removed while the backup read the folder.
                fs::create_dir_all(&directory)?;
                publish(&record, &launch(work, std::env::current_exe()?, config))?;
            }
            if let Some(status) = monitor::status(&directory)? {
                if status.exit.is_some() && work.assignment.intent == Intent::Run {
                    monitor::lost(&directory, status)?;
                }
                continue;
            }
            let launch = launch(work, std::env::current_exe()?, config);
            monitor::lost(&directory, Status::new(&launch))?;
        }
        // The folders can name generations that the restored control does not
        // know. It refuses reports for those, and a refused result is set
        // aside for good. Rounds of earlier generations stay valid.
        self.result_sources = assignments
            .iter()
            .filter(|work| work.manifest.game.is_some())
            .map(|work| (work.assignment.id, work.assignment.generation))
            .collect();
        Ok(settled)
    }

    pub(super) fn finish_restore(&mut self) -> Result<(), Error> {
        fs::remove_file(self.root.join(RESTORED))?;
        File::open(&self.root)?.sync_all()?;
        self.restored = false;
        Ok(())
    }

    pub(super) fn retiring(&self) -> bool {
        self.retiring || self.restored
    }

    /// Reconcile local claims before permitting a replacement, including an
    /// authoritative empty snapshot after a disconnect.
    pub(super) fn retire_absent(&mut self, assignments: &[Work]) -> Result<bool, Error> {
        let wanted: BTreeSet<_> = assignments
            .iter()
            .map(|w| (w.assignment.id, w.assignment.generation))
            .collect();
        let stale: Vec<_> = self.active.difference(&wanted).copied().collect();
        self.retiring = false;
        for key in stale {
            let status = monitor::status(&self.path(key))?;
            if status.as_ref().is_some_and(|s| s.exit.is_some()) {
                atoll_control::server_privacy::pending_commands(
                    &self.path(key),
                    SystemTime::now(),
                    true,
                )?;
                crate::live::retire(&crate::artifacts::data_dir(&self.path(key)), key)?;
                self.active.remove(&key);
            } else {
                self.request_stop(key, status.is_some())?;
                self.retiring = true;
            }
        }
        Ok(self.retiring)
    }
}

fn launch(work: &Work, executable: PathBuf, config: &Config) -> Launch {
    let a = &work.assignment;
    let mut requirements = atoll_control::RuntimeRequirements::from(&work.manifest);
    requirements.development &= work.environment == "dev" && config.environment == "dev";
    Launch {
        instance: a.id,
        template: Some(a.template_id),
        map: work.map_id,
        reviewed_map: work.reviewed_map,
        generation: a.generation,
        port: a.port,
        requirements: Some(requirements),
        secret_names: work.manifest.secrets.clone(),
        executable,
        startup: work.manifest.resources.startup,
        steady: work.manifest.resources.steady,
        grace_ms: config.supervision.grace_ms,
        startup_ms: config.supervision.startup_ms,
        log_bytes: config.supervision.log_bytes,
        cgroup_root: config.cgroup_root.clone(),
    }
}

// A monitor may be between launch and its first receipt. Preserve every
// sign of a claim, even an incomplete one. World data is a sibling.
fn discard_unclaimed(directory: &Path) -> io::Result<()> {
    // Staging refuses an instance folder that is a link. What it points to
    // belongs to somebody else.
    if let Some(instance) = directory.parent()
        && instance.symlink_metadata().is_ok_and(|meta| !meta.is_dir())
    {
        return Ok(());
    }
    for name in ["launch.json", "monitor.lock", "server.lock", "status.json"] {
        if directory.join(name).try_exists()? {
            return Ok(());
        }
    }
    match fs::remove_dir_all(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Every generation directory under an environment root.
fn generations(root: &Path) -> Result<Vec<(Key, PathBuf)>, Error> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root.join("instances"))? {
        let instance = entry?;
        let Ok(id) = instance.file_name().to_string_lossy().parse::<InstanceId>() else {
            continue;
        };
        if !instance.file_type()?.is_dir() {
            return Err(Error::Assignment);
        }
        for child in fs::read_dir(instance.path())? {
            let child = child?;
            let Ok(generation) = child.file_name().to_string_lossy().parse::<u64>() else {
                continue;
            };
            if !child.file_type()?.is_dir() {
                return Err(Error::Assignment);
            }
            found.push(((id, generation), child.path()));
        }
    }
    Ok(found)
}

/// Find generations under an environment root whose server outlived its
/// monitor. Unlike the agent's reads, this never records an exit.
pub(super) fn orphans(root: &Path) -> io::Result<Vec<Orphan>> {
    let mut found = Vec::new();
    let instances = match fs::read_dir(root.join("instances")) {
        Ok(instances) => instances,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(found),
        Err(e) => return Err(e),
    };
    for instance in instances {
        let instance = instance?;
        let Ok(id) = instance.file_name().to_string_lossy().parse::<InstanceId>() else {
            continue;
        };
        if !instance.file_type()?.is_dir() {
            continue;
        }
        for child in fs::read_dir(instance.path())? {
            let child = child?;
            let Ok(generation) = child.file_name().to_string_lossy().parse::<u64>() else {
                continue;
            };
            let directory = child.path();
            if child.file_type()?.is_dir()
                && let Some(survivor) = monitor::orphan(&directory)?
            {
                found.push(Orphan {
                    instance: id,
                    generation,
                    pid: survivor.pid,
                    suspended: survivor.suspended,
                    directory,
                });
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use atoll_store::BlobId;
    use atoll_types::{GroupId, NetworkId, NodeId, TemplateId, Timestamp};
    use atoll_world::MapId;
    use serde_json::{Value, json};

    use super::*;

    type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn work() -> Outcome<Work> {
        let resources = json!({"cpu_millis": 250, "memory_mib": 128});
        Ok(serde_json::from_value(json!({
            "id": InstanceId::generate(), "group_id": GroupId::generate(),
            "node_id": NodeId::generate(), "generation": 1, "port": 25565,
            "intent": "run", "template_id": TemplateId::generate(), "revision": 1,
            "map_id": MapId::generate(),
            "manifest": {
                "runtime_digest": BlobId::digest(b"runtime"),
                "configuration": BlobId::digest(b"configuration"),
                "map": BlobId::digest(b"map"), "protocol": 779, "distro": "arena",
                "capacity": {"players": 10},
                "resources": {"steady": resources, "startup": resources}
            },
            "environment": "dev", "phase": "assigned", "observed_at": Timestamp::now()
        }))?)
    }

    // The monitor command starts this test binary, whose test harness refuses
    // the unknown option and exits.
    fn settle(processes: &mut Processes) -> io::Result<()> {
        for child in processes.helpers.values_mut() {
            child.wait()?;
        }
        processes.reap()
    }

    fn node() -> Outcome<(tempfile::TempDir, Config)> {
        let root = tempfile::tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        }
        let config = Config {
            network_id: NetworkId::generate(),
            node_id: NodeId::generate(),
            environment: "dev".into(),
            labels: Vec::new(),
            network_mbps: None,
            cgroup_root: None,
            supervision: crate::Policy::default(),
        };
        Ok((root, config))
    }

    #[test]
    fn reopening_discards_only_unclaimed_staging_and_keeps_world_data() -> Outcome {
        let _serial = monitor::tests::serial();
        let (root, config) = node()?;
        let w = work()?;
        let (processes, lease) = Processes::open(root.path(), "test", &config)?;
        let staged = processes.directory(&w);
        let instance = staged.parent().unwrap();
        for name in ["1", "2", "3", "data"] {
            fs::create_dir_all(instance.join(name))?;
        }
        fs::write(staged.join("atoll.toml"), [])?;
        fs::write(instance.join("2/monitor.lock"), [])?;
        fs::write(instance.join("3/launch.json"), [])?;
        fs::write(instance.join("data/world"), [])?;
        drop((processes, lease));
        let _node = Processes::open(root.path(), "test", &config)?;
        assert!(!staged.try_exists()?);
        for name in ["2/monitor.lock", "3/launch.json", "data/world"] {
            assert!(instance.join(name).try_exists()?);
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_instance_folder_is_never_cleaned_up() -> Outcome {
        let (root, config) = node()?;
        let (processes, _lease) = Processes::open(root.path(), "control", &config)?;
        let other = tempfile::tempdir()?;
        fs::create_dir(other.path().join("1"))?;
        fs::write(other.path().join("1/world"), [])?;
        let id = InstanceId::generate();
        let instance = processes.root.join("instances").join(id.to_string());
        std::os::unix::fs::symlink(other.path(), &instance)?;
        processes.discard_staging((id, 1))?;
        assert!(other.path().join("1/world").try_exists()?);

        fs::remove_file(&instance)?;
        fs::create_dir_all(instance.join("1"))?;
        processes.discard_staging((id, 1))?;
        assert!(!instance.join("1").try_exists()?);
        Ok(())
    }

    #[tokio::test]
    async fn a_stopped_arena_reports_after_restore_and_reopen() -> Outcome {
        let (root, config) = node()?;
        let env = root.path().join("dev");
        let mut game = work()?;
        game.assignment.generation = 3;
        game.manifest.game = Some(BlobId::digest(b"game"));
        let id = game.assignment.id;
        let instance = env.join("instances").join(id.to_string());
        let dir = instance.join("data/results");
        let run = instance.join("3");
        fs::create_dir_all(&dir)?;
        fs::create_dir(&run)?;
        let record = launch(&game, std::env::current_exe()?, &config);
        publish(&run.join("launch.json"), &record)?;
        monitor::lost(&run, Status::new(&record))?;
        let file = dir.join("round.json");
        let digest = "ab".repeat(32);
        publish(
            &file,
            &json!({
                "key": atoll_control::GameRecord::key_of(id, 3, "ring", &digest, 1, 1),
                "match_id": 1, "round": 1, "game": "ring", "version": "1",
                "digest": digest, "outcome": "finished", "summary": "",
                "placements": [], "stats": []
            }),
        )?;
        fs::write(env.join(RESTORED), "backup")?;
        let (mut p, lease) = Processes::open(root.path(), "control", &config)?;
        assert!(p.reconcile(&[], &config)?);
        assert!(!run.exists());
        assert_eq!(p.result_outboxes().len(), 1);
        p.finish_restore()?;
        drop((p, lease));
        let (mut p, _lease) = Processes::open(root.path(), "control", &config)?;
        p.reap()?;
        assert_eq!(p.result_outboxes().len(), 1);
        crate::outbox::drain(
            &p.result_outboxes(),
            |instance, generation, rows| async move {
                assert_eq!((instance, generation, rows.len()), (id, 3, 1));
                Ok(atoll_control::ResultsReceipt {
                    stored: 1,
                    duplicates: 0,
                })
            },
        )
        .await?;
        assert!(!file.exists());
        p.reap()?;
        assert!(p.result_outboxes().is_empty());
        assert!(dir.is_dir());
        Ok(())
    }

    #[test]
    fn a_restored_node_follows_control_where_its_records_are_newer() -> Outcome {
        let _serial = monitor::tests::serial();
        let (root, config) = node()?;
        let executable = std::env::current_exe()?;
        // Before the disaster, this instance reached generation 2 on another
        // port after the backup had read the store.
        let mut newer = work()?;
        newer.assignment.generation = 2;
        newer.phase = Phase::Preparing;
        let mut again = newer.clone();
        again.assignment.port += 1;
        // Control saw this one ready. Its record was replaced meanwhile.
        let mut started = work()?;
        started.phase = Phase::Ready;
        started.manifest.game = Some(BlobId::digest(b"game"));
        let assignments = [again.clone(), started.clone()];

        let (processes, lease) = Processes::open(root.path(), "control", &config)?;
        let directory = processes.directory(&newer);
        fs::create_dir_all(&directory)?;
        let record = launch(&newer, executable.clone(), &config);
        publish(&directory.join("launch.json"), &record)?;
        monitor::lost(&directory, Status::new(&record))?;
        drop((processes, lease));

        // Without a restore both are refused, as signs of a double assignment.
        let (mut processes, lease) = Processes::open(root.path(), "control", &config)?;
        assert!(!processes.reconcile(&assignments, &config)?);
        assert!(matches!(processes.status(&again), Err(Error::Assignment)));
        assert!(processes.status(&started)?.is_none());
        assert!(matches!(processes.stop(&started), Err(Error::Assignment)));
        drop((processes, lease));

        let marker = root.path().join("dev").join(RESTORED);
        fs::write(&marker, "backup")?;
        // A live monitor keeps its record, and the question stays open.
        let mut running = record.clone();
        running.generation = 7;
        let live = directory.with_file_name("7");
        fs::create_dir_all(&live)?;
        publish(&live.join("launch.json"), &running)?;
        monitor::lost(&live, Status::new(&running))?;
        let mut status: Value = serde_json::from_slice(&fs::read(live.join("status.json"))?)?;
        status["exit"] = Value::Null;
        fs::write(live.join("status.json"), serde_json::to_vec(&status)?)?;
        let held = File::create(live.join("monitor.lock"))?;
        held.try_lock()?;

        let (mut processes, _lease) = Processes::open(root.path(), "control", &config)?;
        assert!(!processes.reconcile(&assignments, &config)?);
        assert!(marker.exists() && live.exists() && processes.retiring());
        fs::remove_dir_all(&live)?;
        drop(held);
        assert!(processes.reconcile(&assignments, &config)?);
        // Rounds go out only under a generation that control knows.
        assert_eq!(
            processes.result_sources,
            BTreeMap::from([(started.assignment.id, started.assignment.generation)])
        );
        assert!(marker.exists() && processes.retiring());
        processes.finish_restore()?;
        assert!(!marker.exists() && !processes.retiring());
        assert!(!directory.exists());
        assert!(processes.status(&again)?.is_none());
        let ended = processes.status(&started)?.ok_or("no receipt")?;
        assert_eq!(ended.exit.as_deref(), Some(monitor::MONITOR_LOST));
        fs::create_dir_all(&directory)?;
        processes.start(&again, executable, &config, ServiceSecrets::new())?;
        settle(&mut processes)?;
        Ok(())
    }

    #[test]
    fn a_server_that_ended_during_the_backup_is_lost_and_not_failed() -> Outcome {
        let (root, config) = node()?;
        let (mut processes, _lease) = Processes::open(root.path(), "control", &config)?;
        let mut running = work()?;
        running.phase = Phase::Ready;
        // Control had asked this one to stop, so its own reason counts.
        let mut stopping = work()?;
        stopping.phase = Phase::Saving;
        stopping.assignment.intent = Intent::Drain;
        let assignments = [running.clone(), stopping.clone()];
        for work in &assignments {
            let directory = processes.directory(work);
            fs::create_dir_all(&directory)?;
            let record = launch(work, std::env::current_exe()?, &config);
            publish(&directory.join("launch.json"), &record)?;
            let mut status = Status::new(&record);
            status.exit = Some("graceful_stop".into());
            publish(&directory.join("status.json"), &status)?;
        }
        let exit = |processes: &Processes, work: &Work| {
            Outcome::Ok(processes.status(work)?.and_then(|status| status.exit))
        };
        processes.reconcile(&assignments, &config)?;
        assert_eq!(
            exit(&processes, &running)?.as_deref(),
            Some("graceful_stop")
        );

        processes.restored = true;
        fs::write(processes.root.join(RESTORED), "backup")?;
        // A prune can remove the launch record while the backup reads.
        for work in &assignments {
            fs::remove_file(processes.directory(work).join("launch.json"))?;
            assert!(processes.status(work).is_err());
        }
        processes.reconcile(&assignments, &config)?;
        assert_eq!(
            exit(&processes, &running)?.as_deref(),
            Some(monitor::MONITOR_LOST)
        );
        assert_eq!(
            exit(&processes, &stopping)?.as_deref(),
            Some("graceful_stop")
        );
        Ok(())
    }

    #[test]
    fn bundled_exclusive_round_stays_open_during_the_party_handoff() -> Outcome {
        use atoll_control::{RuntimePhase, RuntimeReport};
        let (root, config) = node()?;
        let (processes, _lease) = Processes::open(root.path(), "control", &config)?;
        let mut job = work()?;
        job.manifest.distro = "game".into();
        job.manifest.runtime_digest = BlobId::digest(crate::LOCAL_RUNTIME);
        job.manifest.capacity.exclusive_rounds = 1;
        let directory = processes.directory(&job);
        fs::create_dir_all(&directory)?;
        let launch = launch(&job, std::env::current_exe()?, &config);
        publish(&directory.join("launch.json"), &launch)?;
        let lock = File::create(directory.join("monitor.lock"))?;
        lock.lock()?;
        let mut status = Status::new(&launch);
        for (connections, phase, expected) in [
            (0, None, "waiting"),
            (1, None, "waiting"),
            (2, Some("playing"), "playing"),
        ] {
            status.runtime = Some(RuntimeReport {
                phase: if connections == 0 {
                    RuntimePhase::Ready
                } else {
                    RuntimePhase::Serving
                },
                connections: Some(connections),
                game_phase: phase.map(str::to_owned),
                ..Default::default()
            });
            publish(&directory.join("status.json"), &status)?;
            let report = processes.status(&job)?.unwrap().runtime.unwrap();
            assert_eq!(report.game_phase.as_deref(), Some(expected));
        }
        Ok(())
    }

    #[test]
    fn a_live_pin_during_startup_does_not_end_supervision() -> Outcome {
        let (root, config) = node()?;
        let (processes, _lease) = Processes::open(root.path(), "control", &config)?;
        let mut w = work()?;
        let initial = atoll_types::ReleaseId::generate();
        w.manifest.content_release = Some(initial);
        let directory = processes.directory(&w);
        fs::create_dir_all(&directory)?;
        let launch = launch(&w, std::env::current_exe()?, &config);
        publish(&directory.join("launch.json"), &launch)?;
        let lock = File::create(directory.join("monitor.lock"))?;
        lock.lock()?;
        let mut status = Status::new(&launch);
        let path = directory.join("status.json");
        publish(&path, &status)?;
        let target = atoll_types::ReleaseId::generate();
        w.manifest.content_release = Some(target);
        assert!(processes.status(&w)?.unwrap().runtime.is_none());
        status.runtime = Some(atoll_control::RuntimeReport {
            phase: atoll_control::RuntimePhase::Ready,
            release: Some(initial),
            ..Default::default()
        });
        publish(&path, &status)?;
        let report = processes.status(&w)?.unwrap().runtime.unwrap();
        assert_eq!(report.release, Some(initial));
        assert_eq!(report.reload_failure.unwrap().release, target);
        w.manifest.capacity.players += 1;
        assert!(matches!(processes.status(&w), Err(Error::Assignment)));
        Ok(())
    }

    #[test]
    fn a_legacy_development_launch_can_be_withdrawn_without_reassignment() -> Outcome {
        let (root, config) = node()?;
        let (processes, _lease) = Processes::open(root.path(), "control", &config)?;
        let mut work = work()?;
        work.manifest.distro = "dev".into();
        let directory = processes.directory(&work);
        fs::create_dir_all(&directory)?;
        let mut record = launch(&work, std::env::current_exe()?, &config);
        record.requirements.as_mut().unwrap().development = false;
        publish(&directory.join("launch.json"), &record)?;
        monitor::lost(&directory, Status::new(&record))?;
        assert!(processes.status(&work)?.is_some());
        work.environment = "production".into();
        assert!(matches!(processes.status(&work), Err(Error::Assignment)));
        work.assignment.intent = Intent::Stop;
        assert!(processes.status(&work)?.is_some());
        work.assignment.port += 1;
        assert!(matches!(processes.status(&work), Err(Error::Assignment)));
        Ok(())
    }

    #[test]
    fn moving_the_bundle_fences_an_interrupted_launch() -> Outcome {
        let _serial = monitor::tests::serial();
        let (root, config) = node()?;
        let (mut p, _lease) = Processes::open(root.path(), "control", &config)?;
        let mut job = work()?;
        job.phase = Phase::Preparing;
        job.manifest.runtime_digest = BlobId::digest(crate::LOCAL_RUNTIME);
        let dir = p.directory(&job);
        fs::create_dir_all(&dir)?;
        let previous = launch(&job, dir.join("old-bundle"), &config);
        publish(&dir.join("launch.json"), &previous)?;
        let mut wrong = job.clone();
        wrong.assignment.port += 1;
        let exe = std::env::current_exe()?;
        assert!(matches!(
            p.start(&wrong, exe.clone(), &config, ServiceSecrets::new()),
            Err(Error::Assignment)
        ));
        p.start(&job, exe, &config, ServiceSecrets::new())?;
        assert_eq!(
            p.status(&job)?.unwrap().exit.as_deref(),
            Some("spawn_failed")
        );
        monitor::supervise(&dir)?;
        assert!(p.status(&job)?.unwrap().pid.is_none());
        Ok(())
    }

    #[test]
    fn a_node_upgrade_repeats_the_launch_it_already_recorded() -> Outcome {
        let (root, config) = node()?;
        let (mut processes, _lease) = Processes::open(root.path(), "control", &config)?;
        let work = work()?;
        let directory = processes.directory(&work);
        fs::create_dir_all(&directory)?;
        let executable = std::env::current_exe()?;
        processes.start(&work, executable.clone(), &config, ServiceSecrets::new())?;
        settle(&mut processes)?;

        // The node before the upgrade wrote the same record without the IDs.
        let path = directory.join("launch.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path)?)?;
        let fields = record.as_object_mut().ok_or("no launch record")?;
        assert_eq!(fields.remove("map"), Some(json!(work.map_id)));
        assert_eq!(
            fields.remove("template"),
            Some(json!(work.assignment.template_id))
        );
        fs::write(&path, serde_json::to_vec(&record)?)?;
        processes.start(&work, executable.clone(), &config, ServiceSecrets::new())?;
        settle(&mut processes)?;

        let mut moved = work.clone();
        moved.assignment.port += 1;
        assert!(matches!(
            processes.start(&moved, executable, &config, ServiceSecrets::new()),
            Err(Error::Assignment)
        ));
        assert!(processes.reaped());
        Ok(())
    }
}
