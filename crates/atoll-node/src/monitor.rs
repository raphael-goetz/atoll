//! A detached monitor owns the original Child handle, output pipes and exit
//! status. The agent can reconnect without sending a signal to a recycled PID.
//!
//! Two locks prove liveness without trusting a PID alone. Only the monitor
//! holds `monitor.lock`. The server inherits `server.lock` at spawn, so the OS
//! keeps it locked until every process of the server tree has exited, even
//! after the monitor dies. Records from monitors without that lease fall back
//! to the recorded PID and process start time.

mod console;
mod disk;
#[cfg(target_os = "linux")]
mod isolation;
mod limits;
mod logs;

use std::{
    fs::{self, File, TryLockError},
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{self, Child, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, PoisonError, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

use atoll_control::{
    Resources, RuntimeOutcome, RuntimePhase, RuntimeReport, RuntimeRequirements, ServiceSecrets,
};
use atoll_types::{InstanceId, TemplateId};
use atoll_world::MapId;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

use crate::runtime::{self, CONSOLE_CAPABILITY, MonitorLink};
use disk::Disk;
use limits::Limits;
use logs::Capture;

/// Lease inherited by the server process tree. See the module documentation.
const SERVER_LOCK: &str = "server.lock";

/// Pause between two turns of the monitor and of its disk threads.
const TURN: Duration = Duration::from_millis(25);

/// Exit receipt for a generation whose monitor died, recorded once no process
/// of that generation can still run.
pub const MONITOR_LOST: &str = "monitor_lost";

/// A process of a generation whose monitor died before recording an exit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Survivor {
    /// The recorded server, if a live process matches its PID and start time.
    pub pid: Option<u32>,
    /// Stopped by a signal. Only `SIGKILL` or `SIGCONT` reaches it.
    pub suspended: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Launch {
    pub executable: PathBuf,
    pub port: u16,
    pub generation: u64,
    pub instance: InstanceId,
    /// Server template. Absent only for launches recorded before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<TemplateId>,
    /// Identity of the assigned map. Absent without a published map and for
    /// launches recorded before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<MapId>,
    /// Authored scene identity if the delivery was relit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_map: Option<atoll_store::BlobId>,
    /// Absent only for monitors launched before authenticated registration.
    pub requirements: Option<RuntimeRequirements>,
    /// Only references are durable. A retry must fetch fresh values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_names: Vec<String>,
    pub startup: Resources,
    pub steady: Resources,
    pub grace_ms: u64,
    pub startup_ms: u64,
    pub log_bytes: u64,
    pub cgroup_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Status {
    pub monitor_pid: u32,
    pub pid: Option<u32>,
    pub started_at: Option<u64>,
    pub instance: InstanceId,
    pub generation: u64,
    pub ready: bool,
    #[serde(default)]
    pub runtime: Option<RuntimeReport>,
    #[serde(default)]
    pub drained: bool,
    #[serde(default)]
    pub saving: bool,
    pub exit: Option<String>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub rss_bytes: u64,
    pub cpu_millis: u32,
    pub limits_enforced: bool,
    pub log_rotations: u64,
    pub log_error: bool,
    /// Set by [`status`] while a process may outlive a lost monitor.
    #[serde(skip)]
    pub orphan: Option<Survivor>,
}

impl Status {
    pub(crate) fn new(launch: &Launch) -> Self {
        Self {
            monitor_pid: process::id(),
            pid: None,
            started_at: None,
            instance: launch.instance,
            generation: launch.generation,
            ready: false,
            runtime: None,
            drained: false,
            saving: false,
            exit: None,
            exit_code: None,
            signal: None,
            rss_bytes: 0,
            cpu_millis: 0,
            limits_enforced: false,
            log_rotations: 0,
            log_error: false,
            orphan: None,
        }
    }

    fn publish(&self, directory: &Path) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, self)?;
        if self.pid.is_none() || self.exit.is_some() {
            file.as_file().sync_all()?;
        }
        file.persist(directory.join("status.json"))?;
        Ok(())
    }

    fn logs(&mut self, capture: &Capture) {
        self.log_rotations = capture.rotations.load(Relaxed);
        self.log_error = capture.error.load(Relaxed);
    }

    fn finish(&mut self, directory: &Path, reason: &str) -> io::Result<()> {
        self.ready = false;
        self.exit = Some(reason.into());
        // Exit has been proved, including when a lost monitor was recovered.
        // Free the payload before writing a receipt on a possibly full disk.
        self.retire_map(directory);
        if atoll_control::server_privacy::pending_commands(
            directory,
            std::time::SystemTime::now(),
            true,
        )
        .is_err()
        {
            tracing::warn!("could not clear the console spool after exit");
        }
        self.publish(directory)
    }

    fn retire_map(&self, directory: &Path) {
        if crate::arena_map::retire(directory).is_err() {
            tracing::warn!(instance = %self.instance, generation = self.generation,
                "could not remove the private map after exit");
        }
    }

    fn live_child(&self) -> io::Result<bool> {
        let (Some(pid), Some(birth)) = (self.pid, self.started_at) else {
            return Ok(false);
        };
        Ok(running(pid, Some(birth), Some(self.monitor_pid))?.is_some())
    }
}

/// The state of a live process with this PID. A recorded start time or parent
/// must also match, so a recycled PID never does. An exited process that
/// still awaits reaping cannot write and does not count.
fn running(pid: u32, birth: Option<u64>, parent: Option<u32>) -> io::Result<Option<ProcessStatus>> {
    let pid = Pid::from_u32(pid);
    let mut system = System::new().map_err(io::Error::other)?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    Ok(system
        .process(pid)
        .filter(|process| {
            birth.is_none_or(|birth| process.start_time() == birth)
                && parent.is_none_or(|parent| process.parent() == Some(Pid::from_u32(parent)))
                && !matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                )
        })
        .map(|process| process.status()))
}

/// Decide, while holding the lock of a monitor that died without an exit
/// receipt, whether a process of its generation may still run. `None`
/// confirms that none can.
fn survivor(directory: &Path, status: &Status) -> io::Result<Option<Survivor>> {
    let lease = match File::options()
        .write(true)
        .open(directory.join(SERVER_LOCK))
    {
        Ok(lease) => Some(match lease.try_lock() {
            Ok(()) => false,
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Error(e)) => return Err(e),
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    // With a lease, only a matching start time identifies the recorded
    // server. Without one, any process with its PID might be it.
    let recorded = match status.pid {
        Some(pid) if lease.is_none() || status.started_at.is_some() => {
            running(pid, status.started_at, None)?.map(|state| (pid, state))
        }
        _ => None,
    };
    // Monitors before the lease recorded the PID right after the first
    // sample. Without a lease or a PID, nothing can confirm the exit.
    let held = lease.unwrap_or(status.pid.is_none());
    Ok((held || recorded.is_some()).then(|| Survivor {
        pid: recorded.map(|(pid, _)| pid),
        suspended: recorded.is_some_and(|(_, state)| state == ProcessStatus::Stop),
    }))
}

/// A live monitor holds the lock for the entire lifetime of its child. A
/// missing monitor and ambiguous child ownership must never authorize a spawn.
/// Once no process of a generation without its monitor can run, record the
/// exit so the node can release the generation.
pub(crate) fn status(directory: &Path) -> io::Result<Option<Status>> {
    let status = inspect(directory, true)?;
    // An earlier attempt may have failed, or this may be a receipt from an
    // older monitor. The read-only orphan probe never changes the directory.
    if let Some(ended) = &status
        && ended.exit.is_some()
    {
        ended.retire_map(directory);
    }
    Ok(status)
}

/// Report a process that outlived its monitor without changing any record.
pub(crate) fn orphan(directory: &Path) -> io::Result<Option<Survivor>> {
    Ok(inspect(directory, false)?.and_then(|status| status.orphan))
}

/// Record that a generation has ended with its monitor. Only for a restored
/// directory, and only if no process of that generation can still run.
pub(crate) fn lost(directory: &Path, mut status: Status) -> io::Result<()> {
    status.finish(directory, MONITOR_LOST)
}

fn inspect(directory: &Path, release: bool) -> io::Result<Option<Status>> {
    let path = directory.join("status.json");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut snapshot: Status = serde_json::from_reader(&file)?;
    snapshot.ready &= snapshot
        .runtime
        .as_ref()
        .is_some_and(|r| r.phase.accepting());
    if snapshot.exit.is_none() {
        let lock = File::options()
            .write(true)
            .open(directory.join("monitor.lock"))?;
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) => {
                // A just-exited process can be absent or a zombie while the
                // monitor is still draining logs. Wait for its exit receipt.
                if !snapshot.live_child()? {
                    snapshot.ready = false;
                    snapshot.pid = None;
                }
                // Samples normally arrive every second. A blocked disk delays
                // them while the server plays on, but a suspended monitor or a
                // failed disk must not preserve old readiness indefinitely.
                snapshot.ready &= file
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age < runtime::PATIENCE);
            }
            Err(TryLockError::Error(e)) => return Err(e),
            Ok(()) => {
                // The monitor may have published an exit just after our read.
                snapshot = serde_json::from_reader(File::open(path)?)?;
                if snapshot.exit.is_none() {
                    // Holding this lock keeps every other reader from releasing
                    // the claim concurrently. No monitor restarts in a claimed
                    // directory, so a confirmed exit cannot be undone.
                    let survivor = survivor(directory, &snapshot)?;
                    if survivor.is_none() && release {
                        tracing::warn!(instance = %snapshot.instance, generation = snapshot.generation,
                            "lost monitor, every server process has exited, releasing the generation");
                        snapshot.finish(directory, MONITOR_LOST)?;
                    } else {
                        // The claim remains reserved. Keep supervising
                        // independently verified siblings.
                        snapshot.orphan = survivor;
                        snapshot.pid = None;
                        snapshot.ready = false;
                        snapshot.limits_enforced = false;
                    }
                }
            }
        }
    }
    Ok(Some(snapshot))
}

impl Launch {
    /// Whether this record describes the same launch. One written before a node
    /// upgrade does not name its template and map yet.
    pub(crate) fn repeats(&self, launch: &Self) -> bool {
        let mut recorded = self.clone();
        recorded.template = recorded.template.or(launch.template);
        recorded.map = recorded.map.or(launch.map);
        recorded.reviewed_map = recorded.reviewed_map.or(launch.reviewed_map);
        recorded == *launch
    }

    fn read(directory: &Path) -> io::Result<Self> {
        let launch: Self = serde_json::from_reader(File::open(directory.join("launch.json"))?)?;
        if !directory.is_absolute()
            || !launch.executable.is_absolute()
            || launch.port == 0
            || launch.requirements.is_none()
        {
            return Err(io::Error::other("invalid instance launch"));
        }
        Ok(launch)
    }

    fn server(&self, directory: &Path) -> Command {
        let mut command = Command::new(&self.executable);
        let workers = self.workers().to_string();
        command
            .current_dir(directory)
            .args(["--config", "atoll.toml", "--data-dir", "../data", "--port"])
            .arg(self.port.to_string())
            .env_clear()
            .env("ATOLL_INSTANCE_ID", self.instance.to_string())
            .env("ATOLL_GENERATION", self.generation.to_string())
            .env("ATOLL_RUNTIME_LINK", crate::runtime::CHECKPOINT_LINK)
            .env("TOKIO_WORKER_THREADS", &workers)
            .env("RAYON_NUM_THREADS", &workers);
        if let Some(template) = self.template {
            command.env("ATOLL_TEMPLATE_ID", template.to_string());
        }
        if let Some(map) = self.map {
            command.env("ATOLL_MAP_ID", map.to_string());
        }
        if let Some(reviewed) = self.reviewed_map {
            command.env("ATOLL_REVIEWED_MAP", reviewed.to_string());
        }
        command
    }

    fn spawn(
        &self,
        directory: &Path,
        lease: Option<&File>,
        input: io::PipeReader,
    ) -> io::Result<Child> {
        let development = self.requirements.as_ref().is_some_and(|r| r.development);
        let mut command =
            if self.cgroup_root.is_some() || (cfg!(target_os = "linux") && development) {
                let mut helper = Command::new(std::env::current_exe()?);
                helper
                    .env_clear()
                    .env("TOKIO_WORKER_THREADS", "1")
                    .args(["node", "exec-server", "--directory"])
                    .arg(directory);
                helper
            } else {
                self.server(directory)
            };
        command
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        spawn(&mut command, lease)
    }
}

/// The only way this crate starts a child. A spawn holds a process-wide lock,
/// so no other thread's child can start while a lease copy is inheritable.
/// With a lease, exactly this child gets a copy of it. The descriptor itself
/// stays close-on-exec, and the copy exists only until the spawn returns.
pub(crate) fn spawn(command: &mut Command, lease: Option<&File>) -> io::Result<Child> {
    static SPAWNS: Mutex<()> = Mutex::new(());
    let _exclusive = SPAWNS.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(unix)]
    let _copy = lease.map(inheritable_copy).transpose()?;
    #[cfg(not(unix))]
    let _ = lease;
    command.spawn()
}

/// Internal Linux helper. Apply the configured resource and filesystem
/// restrictions before exec without running a pre-exec callback after fork.
pub fn exec_server(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if cfg!(target_os = "linux") {
        use std::os::unix::process::CommandExt;

        let launch = Launch::read(directory)?;
        let development = launch.requirements.as_ref().is_some_and(|r| r.development);
        if !development && launch.cgroup_root.is_none() {
            return Err(io::Error::other("missing server restrictions"));
        }
        if launch.cgroup_root.is_some()
            && let Err(error) = launch.join()
        {
            File::create_new(directory.join("limits_failed"))?;
            return Err(error);
        }
        let mut command = launch.server(directory);
        #[cfg(target_os = "linux")]
        if development {
            command.env("TMPDIR", directory);
            if let Err(error) = isolation::confine(directory, &launch) {
                File::create_new(directory.join("isolation_failed"))?;
                return Err(error);
            }
        }
        return Err(command.exec());
    }
    Err(io::Error::other("cgroup v2 requires Linux"))
}

// Serialize an interrupted handoff with the original monitor. Once any
// status is published, even a delayed invocation can no longer claim it.
fn unclaimed(directory: &Path) -> io::Result<Option<File>> {
    let lease = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("monitor.lock"))?;
    match lease.try_lock() {
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(e)) => return Err(e),
        Ok(()) => {}
    }
    if directory.join("status.json").try_exists()? {
        return Ok(None);
    }
    Ok(Some(lease))
}

/// Recover a handoff whose original helper may still be starting.
/// A monitor holding the lock can still publish its own claim. Otherwise
/// fence any delayed helper with a terminal receipt before allowing a retry.
pub(crate) fn recover_handoff(directory: &Path) -> io::Result<()> {
    let Some(_lease) = unclaimed(directory)? else {
        return Ok(());
    };
    let _server = server_lease(directory)?;
    let launch = Launch::read(directory)?;
    let reason = if launch.secret_names.is_empty() {
        "spawn_failed"
    } else {
        "secret_handoff_failed"
    };
    Status::new(&launch).finish(directory, reason)
}

/// Run one generation's detached monitor. Concurrent invocations and retries
/// after an uncertain launch cannot start a second child for this directory.
pub fn supervise(directory: &Path) -> io::Result<()> {
    let launch = Launch::read(directory)?;
    let Some(_lease) = unclaimed(directory)? else {
        return Ok(());
    };
    // Created before the claim, so every claim of this version has a lease.
    let server_lease = server_lease(directory)?;
    let mut state = Status::new(&launch);
    fs::create_dir_all(directory.join("../data"))?;
    let mut system = System::new().map_err(io::Error::other)?;
    // This durable claim must precede the spawn. A monitor failure in the
    // ambiguous interval requires explicit recovery, never a speculative retry.
    state.publish(directory)?;
    let Ok(limits) = launch.limits() else {
        return state.finish(directory, "limits_failed");
    };
    if directory.join("stop").exists() {
        return state.finish(directory, "cancelled");
    }
    // A monitor started to finish a cancellation needs no values. For a
    // real start, even an interrupted handoff must fail before server spawn.
    let secrets = if launch.secret_names.is_empty() {
        ServiceSecrets::new()
    } else {
        match runtime::read_start(io::stdin().lock()) {
            Ok(values) if runtime::complete(&launch.secret_names, &values) => values,
            _ => return state.finish(directory, "secret_handoff_failed"),
        }
    };
    let Ok(capture) = Capture::new(&secrets) else {
        return state.finish(directory, "log_setup_failed");
    };
    let Ok(probe) = TcpListener::bind((Ipv4Addr::LOCALHOST, launch.port)) else {
        return state.finish(directory, "port_busy");
    };
    let Ok(mut link) = MonitorLink::bind(&launch) else {
        return state.finish(directory, "link_setup_failed");
    };
    let Ok(input) = link.bootstrap(&launch, secrets) else {
        return state.finish(directory, "link_setup_failed");
    };
    if directory.join("stop").exists() {
        return state.finish(directory, "cancelled");
    }
    let publisher = directory.to_owned();
    let Ok(disk) = Disk::start(directory, &launch, move |state| state.publish(&publisher)) else {
        return state.finish(directory, "monitor_error");
    };
    drop(probe);
    let Ok(mut child) = launch.spawn(directory, server_lease.as_ref(), input) else {
        drop(disk);
        return state.finish(directory, "spawn_failed");
    };
    // The child holds its inherited copy from the moment it exists.
    drop(server_lease);
    state.pid = Some(child.id());
    state.limits_enforced = limits.is_some();
    let capture = Arc::new(capture);
    let readers = start_logs(directory, &mut child, &capture, launch.log_bytes);
    let result = if readers.is_ok() {
        Watch {
            launch: &launch,
            disk: &disk,
            limits: limits.as_ref(),
            system: &mut system,
            state: &mut state,
            capture: &capture,
        }
        .run(&mut child, &mut link)
    } else {
        state.log_error = true;
        Ok("log_setup_failed")
    };
    // Never release ownership on a monitor error without confirming exit.
    if child.try_wait()?.is_none() {
        child.kill()?;
    }
    let exit = child.wait()?;
    state.exit_code = exit.code();
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        state.signal = exit.signal();
    }
    if let Ok(readers) = readers {
        capture.finish(readers);
        state.logs(&capture);
    }
    drop(limits);
    let reason = if directory.join("limits_failed").exists() {
        state.limits_enforced = false;
        "limits_failed"
    } else if directory.join("isolation_failed").exists() {
        "isolation_failed"
    } else {
        result.unwrap_or("monitor_error")
    };
    // The exit receipt must follow the last sample.
    drop(disk);
    state.finish(directory, reason)
}

/// Lock `server.lock`. The server inherits a copy of this open file (see
/// `spawn`), and every process sharing it keeps the lock until it exits, so
/// the OS releases it only after the whole server tree is gone, whatever
/// happens to this monitor. Other platforms create no lease and fall back to
/// the recorded PID and start time.
fn server_lease(directory: &Path) -> io::Result<Option<File>> {
    #[cfg(unix)]
    {
        let lease = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(SERVER_LOCK))?;
        // Only an earlier server of this generation could still hold it.
        lease.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::other("server lease already held"),
            TryLockError::Error(e) => e,
        })?;
        Ok(Some(lease))
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        Ok(None)
    }
}

/// A descriptor on the same open file, and so the same lock, that survives
/// `exec`. Only `spawn` creates one, and only for the length of one spawn.
#[cfg(unix)]
fn inheritable_copy(lease: &File) -> io::Result<rustix::fd::OwnedFd> {
    Ok(rustix::io::dup(lease)?)
}

fn start_logs(
    directory: &Path,
    child: &mut Child,
    capture: &Arc<Capture>,
    limit: u64,
) -> io::Result<[thread::JoinHandle<()>; 2]> {
    let missing = || io::Error::other("missing child pipe");
    let out = child.stdout.take().ok_or_else(missing)?;
    let err = child.stderr.take().ok_or_else(missing)?;
    Ok([
        capture.spawn(directory, "stdout.log", limit, out)?,
        capture.spawn(directory, "stderr.log", limit, err)?,
    ])
}

/// How long the server went without a sign of health while the monitor watched.
struct Health {
    turn: Instant,
    started: Instant,
    last: Option<Instant>,
    /// The disk operation under way and how much of it was already excused.
    disk: Option<(Instant, Duration)>,
    /// How much was excused since the last answered probe.
    excused: Duration,
}

impl Health {
    const LIMIT: Duration = Duration::from_secs(5);
    /// A turn takes milliseconds. After a longer one the monitor itself stood
    /// still, answered nobody and saw nothing.
    const STALL: Duration = Duration::from_secs(1);

    fn new(now: Instant) -> Self {
        Self {
            turn: now,
            started: now,
            last: None,
            disk: None,
            excused: Duration::ZERO,
        }
    }

    /// The server answered a probe.
    fn seen(&mut self, now: Instant) {
        self.last = Some(now);
        self.excused = Duration::ZERO;
    }

    /// Begin a turn. A stall of the monitor counts neither towards the health
    /// window nor towards the time to start. Returns its length. The window
    /// does not start again, or a server that hangs would be kept for ever on
    /// a host that stalls again and again.
    fn turn(&mut self, now: Instant) -> Option<Duration> {
        let stall = now.duration_since(self.turn);
        self.turn = now;
        (stall >= Self::STALL).then(|| {
            self.started += stall;
            self.last = self.last.map(|last| last + stall);
            stall
        })
    }

    /// Leave out the time in which the disk is blocked. The server may wait
    /// for the same disk, on its only thread, and then reports nothing. One
    /// silence is excused for at most as long as a server waits for its monitor,
    /// however many slow operations follow each other in it.
    fn excuse_disk(&mut self, now: Instant, busy: Option<Instant>) {
        let Some(since) = busy else {
            self.disk = None;
            return;
        };
        let blocked = now.duration_since(since);
        if blocked < Self::STALL {
            return;
        }
        let counted = match self.disk {
            Some((start, counted)) if start == since => counted,
            _ => Duration::ZERO,
        };
        self.disk = Some((since, blocked));
        let more = blocked
            .saturating_sub(counted)
            .min(runtime::PATIENCE.saturating_sub(self.excused));
        self.excused += more;
        self.last = self.last.map(|last| (last + more).min(now));
    }

    fn lost(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|last| now.duration_since(last) >= Self::LIMIT)
    }
}

/// Everything here runs on the thread that answers the server, so none of it
/// may wait for the disk. File access belongs to [Disk].
struct Watch<'a> {
    launch: &'a Launch,
    disk: &'a Disk,
    limits: Option<&'a Limits>,
    system: &'a mut System,
    state: &'a mut Status,
    capture: &'a Capture,
}

impl Watch<'_> {
    fn run(&mut self, child: &mut Child, link: &mut MonitorLink) -> io::Result<&'static str> {
        let mut health = Health::new(Instant::now());
        let mut last_sample = None;
        let mut paused_for_save = false;
        let mut stopping: Option<Instant> = None;
        let mut requested = false;
        let mut last_line = None;
        link.instructions = self.disk.instructions();
        let mut next_probe = health.started;
        let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, self.launch.port));
        loop {
            if let Some(exit) = child.try_wait()? {
                return Ok(exit_reason(exit, requested, self.state.runtime.as_ref()));
            }
            let now = Instant::now();
            if let Some(stall) = health.turn(now) {
                tracing::warn!(instance = %self.launch.instance, millis = stall.as_millis() as u64,
                    "the monitor stood still, its server gets that time back");
                link.excuse(stall);
                stopping = stopping.map(|stop| stop + stall);
            }
            health.excuse_disk(now, self.disk.busy_since());
            let mut changed = false;
            if !requested && self.disk.stop_requested()? {
                requested = true;
                self.state.ready = false;
                stopping.get_or_insert(now);
                changed = true;
            }
            // Offer spooled console lines only to a runtime that takes them.
            let spooled = if stopping.is_none()
                && self
                    .state
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.capabilities.contains(CONSOLE_CAPABILITY))
            {
                self.disk.lines(last_line.as_deref())
            } else {
                Vec::new()
            };
            let mut outbox: Vec<String> = spooled.iter().map(|(_, line)| line.clone()).collect();
            let offered = outbox.len();
            match link.poll(
                self.launch,
                self.state.runtime.as_ref(),
                stopping.is_some(),
                now,
                &mut outbox,
            ) {
                Ok(Some(report)) => {
                    let delivered = &spooled[..offered - outbox.len()];
                    if let Some((last, _)) = delivered.last() {
                        last_line = Some(last.clone());
                        self.disk.delivered(delivered);
                    }
                    changed |= self.state.runtime.as_ref().is_none_or(|old| {
                        old.phase != report.phase
                            || old.metrics.players != report.metrics.players
                            || old.arena != report.arena
                            || old.dev != report.dev
                    });
                    if report.phase == RuntimePhase::Draining {
                        // A direct host signal can also initiate drain. Allow
                        // the full save deadline even without a control request.
                        stopping.get_or_insert(now);
                        self.state.ready = false;
                        self.state.drained = true;
                    }
                    self.state.saving |= report.phase == RuntimePhase::Saving;
                    self.state.runtime = Some(report);
                }
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok("startup_timeout"),
                Err(_) => return Ok("registration_failed"),
            }
            if let Some(stop) = stopping {
                if now.duration_since(stop).as_millis() >= u128::from(self.launch.grace_ms) {
                    return Ok("forced_stop");
                }
            } else {
                let engine_ready = self
                    .state
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.phase.accepting())
                    && link.fresh(now);
                // The first tick after a long save starts a fresh probe window.
                // Readiness still requires a successful connection.
                if engine_ready && paused_for_save && health.last.is_some() {
                    health.last = Some(now);
                    next_probe = now;
                }
                paused_for_save = !engine_ready && link.saving(now);
                if !engine_ready {
                    changed |= self.state.ready;
                    self.state.ready = false;
                } else if now >= next_probe {
                    let ready =
                        TcpStream::connect_timeout(&endpoint, Duration::from_millis(100)).is_ok();
                    if ready {
                        if health.last.is_none()
                            && let Some(limits) = self.limits
                            && limits.apply(self.launch.steady).is_err()
                        {
                            return Ok("limits_failed");
                        }
                        health.seen(now);
                    }
                    changed |= ready != self.state.ready;
                    self.state.ready = ready;
                    next_probe = now + Duration::from_millis(if ready { 1000 } else { 100 });
                }
                // A save can delay ticks, not excuse a dead listener on
                // a runtime that is still ticking normally.
                if health.lost(now) && (engine_ready || !link.saving(now)) {
                    return Ok("health_timeout");
                }
                if health.last.is_none()
                    && now.duration_since(health.started).as_millis()
                        >= u128::from(self.launch.startup_ms)
                {
                    return Ok("startup_timeout");
                }
            }
            if changed
                || last_sample.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1))
            {
                self.sample(child);
                self.state.logs(self.capture);
                self.disk.publish(self.state);
                last_sample = Some(now);
            }
            thread::sleep(TURN);
        }
    }

    fn sample(&mut self, child: &Child) {
        let pid = Pid::from_u32(child.id());
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_memory()
                .with_cpu(),
        );
        if let Some(process) = self.system.process(pid) {
            self.state.started_at = Some(process.start_time());
            self.state.rss_bytes = process.memory();
            self.state.cpu_millis = (process.cpu_usage() * 10.0).round() as u32;
        }
    }
}

fn exit_reason(exit: ExitStatus, stopping: bool, report: Option<&RuntimeReport>) -> &'static str {
    if stopping && exit.success() && report.is_some_and(|r| r.phase == RuntimePhase::Preparing) {
        return "cancelled";
    }
    match report.and_then(|r| r.outcome.as_ref()) {
        Some(RuntimeOutcome::StartupFailed) => "startup_failed",
        Some(RuntimeOutcome::SaveFailed) => "save_failed",
        Some(RuntimeOutcome::EngineFailed) => "engine_failed",
        Some(RuntimeOutcome::Saved { .. } | RuntimeOutcome::Discarded)
            if stopping && exit.success() =>
        {
            "graceful_stop"
        }
        _ => "process_exit",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn launch() -> io::Result<Launch> {
        Ok(Launch {
            executable: std::env::current_exe()?,
            port: 1,
            instance: InstanceId::generate(),
            template: Some(TemplateId::generate()),
            map: Some(MapId::generate()),
            reviewed_map: None,
            generation: 1,
            requirements: Some(RuntimeRequirements::default()),
            secret_names: Vec::new(),
            startup: Resources::default(),
            steady: Resources::default(),
            grace_ms: 100,
            startup_ms: 100,
            log_bytes: 4096,
            cgroup_root: None,
        })
    }

    #[test]
    fn scenes_receive_the_reviewed_world_while_readiness_keeps_the_delivery() -> io::Result<()> {
        let mut job = launch()?;
        let source = atoll_store::BlobId::digest(b"reviewed");
        let delivery = atoll_store::BlobId::digest(b"relit");
        job.requirements.as_mut().unwrap().map = Some(delivery);
        let older = job.clone();
        job.reviewed_map = Some(source);
        assert!(older.repeats(&job));
        let command = job.server(Path::new("."));
        let reviewed = command
            .get_envs()
            .find(|(name, _)| *name == "ATOLL_REVIEWED_MAP")
            .and_then(|(_, value)| value)
            .and_then(|value| value.to_str());
        assert_eq!(reviewed, Some(source.to_string().as_str()));
        assert_eq!(job.requirements.as_ref().unwrap().map, Some(delivery));
        let mut changed = job.clone();
        changed.reviewed_map = Some(delivery);
        assert!(!job.repeats(&changed));
        Ok(())
    }

    fn start_time() -> io::Result<u64> {
        let pid = Pid::from_u32(process::id());
        let mut system = System::new().map_err(io::Error::other)?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        Ok(system
            .process(pid)
            .ok_or(io::ErrorKind::NotFound)?
            .start_time())
    }

    // A spawn on another test thread briefly shares every open file
    // description, including just-closed locked ones, until the child execs.
    static SPAWNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn serial() -> std::sync::MutexGuard<'static, ()> {
        SPAWNS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // Tolerate a lock that a concurrent spawn holds for a few microseconds.
    fn held(dir: &Path) -> bool {
        (0..50).any(|_| {
            let held = status(dir).is_ok_and(|s| {
                s.is_some_and(|s| {
                    s.exit.is_none() && s.orphan.is_some() && !s.ready && s.pid.is_none()
                })
            });
            if !held {
                thread::sleep(Duration::from_millis(2));
            }
            held
        })
    }

    fn orphan_pid(dir: &Path) -> Option<u32> {
        (0..50).find_map(|_| {
            let pid = orphan(dir).ok().flatten().and_then(|s| s.pid);
            if pid.is_none() {
                thread::sleep(Duration::from_millis(2));
            }
            pid
        })
    }

    #[test]
    fn recycled_pid_and_abandoned_claim_cannot_be_adopted() -> io::Result<()> {
        let _serial = serial();
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        let lease = File::create_new(dir.join("monitor.lock"))?;
        lease.lock()?;
        let mut state = Status::new(&launch()?);
        state.pid = Some(process::id());
        state.started_at = Some(1);
        state.ready = true;
        state.publish(dir)?;
        assert!(status(dir)?.is_some_and(|s| !s.ready && s.pid.is_none() && s.orphan.is_none()));
        drop(lease);
        // A record without a server lease predates it. A live process with
        // the recorded PID and start time still owns the claim.
        state.started_at = Some(start_time()?);
        state.publish(dir)?;
        assert!(held(dir));
        assert_eq!(orphan_pid(dir), Some(process::id()));
        // A recycled PID proves that the recorded server has exited.
        state.started_at = Some(1);
        state.publish(dir)?;
        assert!(orphan(dir)?.is_none());
        assert!(
            serde_json::from_reader::<_, Status>(File::open(dir.join("status.json"))?)?
                .exit
                .is_none()
        );
        assert!(status(dir)?.is_some_and(|s| s.exit.as_deref() == Some(MONITOR_LOST) && !s.ready));
        // The receipt is durable and later reads do not probe again.
        assert!(
            serde_json::from_reader::<_, Status>(File::open(dir.join("status.json"))?)?
                .exit
                .is_some_and(|exit| exit == MONITOR_LOST)
        );
        Ok(())
    }

    #[test]
    fn only_a_confirmed_exit_reclaims_the_packed_map_and_abandoned_restore() -> io::Result<()> {
        let _serial = serial();
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        let private = dir.join(".tmp-atoll-map/interrupted/world");
        let packed = dir.join("arena-map.json");
        let diagnostic = dir.join(".tmp-other");
        fs::create_dir_all(&private)?;
        fs::write(&packed, "[]")?;
        fs::write(&diagnostic, "keep")?;
        let mut state = Status::new(&launch()?);
        state.publish(dir)?;
        File::create_new(dir.join("monitor.lock"))?;
        let server = File::create_new(dir.join(SERVER_LOCK))?;
        server.lock()?;
        assert!(held(dir));
        assert!(packed.is_file() && private.is_dir());
        drop(server);
        assert!(orphan(dir)?.is_none());
        assert!(packed.is_file() && private.is_dir());
        assert!(status(dir)?.is_some_and(|s| s.exit.as_deref() == Some(MONITOR_LOST)));
        assert!(!packed.exists() && !private.exists());
        assert!(diagnostic.exists() && dir.join("status.json").exists());

        // Older monitors could leave the payload after writing the receipt.
        fs::write(&packed, "[]")?;
        assert!(status(dir)?.is_some_and(|s| s.exit.is_some()));
        assert!(!packed.exists());

        // A graceful shutdown cleans up without waiting for another poll.
        fs::write(&packed, "[]")?;
        state.finish(dir, "graceful_stop")?;
        assert!(!packed.exists());
        Ok(())
    }

    #[test]
    fn lost_monitor_waits_for_the_inherited_server_lease() -> io::Result<()> {
        let _serial = serial();
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        File::create_new(dir.join("monitor.lock"))?;
        // A separate open file description stands in for the server tree.
        let server = File::create_new(dir.join(SERVER_LOCK))?;
        server.lock()?;
        let mut state = Status::new(&launch()?);
        state.publish(dir)?;
        // The monitor died before recording a PID. Only the lease can tell.
        assert!(held(dir));
        assert_eq!(orphan(dir)?, Some(Survivor::default()));
        // A matching PID and start time keep the claim even without the lease.
        state.pid = Some(process::id());
        state.started_at = Some(start_time()?);
        state.publish(dir)?;
        drop(server);
        assert!(held(dir));
        // Without a start time, a PID alone cannot identify the server.
        state.started_at = None;
        state.publish(dir)?;
        assert!(status(dir)?.is_some_and(|s| s.exit.as_deref() == Some(MONITOR_LOST)));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn spawned_processes_inherit_the_server_lease() -> io::Result<()> {
        let _serial = serial();
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        let lease = server_lease(dir)?.ok_or(io::ErrorKind::Unsupported)?;
        let mut child = spawn(Command::new("sleep").arg("30"), Some(&lease))?;
        drop(lease);
        let probe = File::options().write(true).open(dir.join(SERVER_LOCK))?;
        assert!(matches!(probe.try_lock(), Err(TryLockError::WouldBlock)));
        child.kill()?;
        child.wait()?;
        probe.try_lock()?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn only_the_intended_child_gets_the_lease() -> io::Result<()> {
        use rustix::io::{FdFlags, fcntl_getfd};

        let _serial = serial();
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        let lease = server_lease(dir)?.ok_or(io::ErrorKind::Unsupported)?;
        // The lease itself never survives an exec, whoever spawns.
        assert!(fcntl_getfd(&lease)?.contains(FdFlags::CLOEXEC));
        let mut server = spawn(Command::new("sleep").arg("30"), Some(&lease))?;
        // A child started afterwards through the same door gets no copy.
        let mut other = spawn(Command::new("sleep").arg("30"), None)?;
        drop(lease);
        let probe = File::options().write(true).open(dir.join(SERVER_LOCK))?;
        other.kill()?;
        other.wait()?;
        assert!(matches!(probe.try_lock(), Err(TryLockError::WouldBlock)));
        server.kill()?;
        server.wait()?;
        probe.try_lock()?;
        Ok(())
    }

    #[test]
    fn a_launch_recorded_before_an_upgrade_is_repeated() -> io::Result<()> {
        let launch = launch()?;
        assert!(launch.repeats(&launch));
        let mut record = serde_json::to_value(&launch)?;
        for name in ["template", "map"] {
            assert!(
                record
                    .as_object_mut()
                    .and_then(|r| r.remove(name))
                    .is_some()
            );
        }
        let old: Launch = serde_json::from_value(record)?;
        assert!(old.repeats(&launch));
        // A missing field excuses no other difference, and a named one counts.
        for other in [
            Launch {
                port: 2,
                ..launch.clone()
            },
            Launch {
                generation: 2,
                ..launch.clone()
            },
        ] {
            assert!(!old.repeats(&other));
        }
        let moved = Launch {
            template: Some(TemplateId::generate()),
            ..launch.clone()
        };
        assert!(!launch.repeats(&moved));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_late_status_keeps_the_server_ready_for_30_seconds() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        let lease = File::create_new(dir.join("monitor.lock"))?;
        lease.lock()?;
        // This process stands in for the server and its parent for the monitor.
        let mut state = Status::new(&launch()?);
        state.monitor_pid = std::os::unix::process::parent_id();
        state.pid = Some(process::id());
        state.started_at = Some(start_time()?);
        state.ready = true;
        state.runtime = Some(RuntimeReport {
            phase: RuntimePhase::Serving,
            ..Default::default()
        });
        state.publish(dir)?;
        let file = File::options().write(true).open(dir.join("status.json"))?;
        let mut ready = Vec::new();
        for age in [0, 20, 31] {
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age))?;
            ready.push(status(dir)?.is_some_and(|s| s.ready && s.pid.is_some()));
        }
        assert_eq!(ready, [true, true, false]);
        Ok(())
    }

    #[test]
    fn a_stall_of_the_monitor_does_not_count_against_the_server() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut health = Health::new(start);
        assert_eq!(health.turn(at(25)), None);
        health.last = Some(at(25));
        // Twenty seconds in which nobody answered or looked at the server.
        assert_eq!(health.turn(at(20_025)), Some(Duration::from_secs(20)));
        assert!(!health.lost(at(20_025)));
        assert_eq!(health.started, at(20_000));
        assert_eq!(health.last, Some(at(20_025)));
        // The window is as strict as ever while the monitor watches.
        for millis in (20_050..25_025).step_by(25) {
            assert_eq!(health.turn(at(millis)), None);
            assert!(!health.lost(at(millis)));
        }
        assert!(health.lost(at(25_025)));
        // Between stalls that come again and again, the time still adds up.
        let mut health = Health::new(start);
        health.last = Some(start);
        for round in 0..5 {
            assert!(!health.lost(at(round * 11_000)));
            for step in (0..1_000).step_by(100) {
                health.turn(at(round * 11_000 + step + 100));
            }
            health.turn(at((round + 1) * 11_000));
        }
        assert!(health.lost(at(55_000)));
    }

    #[test]
    fn a_blocked_disk_does_not_count_against_the_server_for_30_seconds() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let ended = |busy: &dyn Fn(u64) -> Option<Instant>| {
            let mut health = Health::new(start);
            health.last = Some(start);
            (0..120_000).step_by(25).find(|&millis| {
                health.turn(at(millis));
                health.excuse_disk(at(millis), busy(millis));
                health.lost(at(millis))
            })
        };
        // The server never answers again. A disk that works excuses nothing,
        // and neither do operations that end within a second.
        assert_eq!(ended(&|_| None), Some(5_000));
        assert_eq!(ended(&|now| Some(at(now / 900 * 900))), Some(5_000));
        // Blocked from the first second until the 21st, or for good.
        let until = |end| move |now| (1_000..end).contains(&now).then(|| at(1_000));
        assert_eq!(ended(&until(21_000)), Some(25_000 - 25));
        assert_eq!(ended(&until(u64::MAX)), Some(35_000));
        // Blocked again and again, with a second in between. The seconds add up.
        let again = |now: u64| (now % 10_000 >= 1_000).then(|| at(now / 10_000 * 10_000 + 1_000));
        assert_eq!(ended(&again), Some(31_925));
        // Every write is slow, and there is hardly a pause: 30 seconds in all.
        let slow = |now: u64| (now % 3_000 >= 25).then(|| at(now / 3_000 * 3_000 + 25));
        assert_eq!(ended(&slow), Some(35_000));

        // A server that answers in between has its 30 seconds again.
        let mut health = Health::new(start);
        health.seen(start);
        let first = (0..120_000).step_by(25).find(|&millis| {
            if millis == 30_000 {
                health.seen(at(millis));
            }
            health.turn(at(millis));
            health.excuse_disk(at(millis), again(millis));
            health.lost(at(millis))
        });
        assert_eq!(first, Some(61_925));
    }

    /// A monitor thread over a stand-in for the server, with a disk whose
    /// writes report their start and then wait until the test lets them end.
    #[cfg(unix)]
    struct Stage {
        dir: tempfile::TempDir,
        server: crate::RuntimeLink,
        report: RuntimeReport,
        _endpoint: TcpListener,
        input: Option<process::ChildStdin>,
        writes: std::sync::mpsc::Receiver<Status>,
        release: std::sync::mpsc::Sender<()>,
        monitor: thread::JoinHandle<io::Result<(&'static str, Status)>>,
    }

    #[cfg(unix)]
    fn stage() -> io::Result<Stage> {
        use std::sync::mpsc;

        let directory = tempfile::tempdir()?;
        let dir = directory.path().to_owned();
        let (mut launch, mut link, server, report) = runtime::tests::linked_pair()?;
        let endpoint = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        launch.port = endpoint.local_addr()?.port();
        launch.grace_ms = 60_000;
        // `cat` stands in for the server process until its input closes.
        let mut child = {
            let _serial = serial();
            spawn(
                Command::new("cat")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null()),
                None,
            )?
        };
        let input = child.stdin.take();
        // Each write reports its start, then waits until the test lets it end.
        let (started, writes) = mpsc::channel();
        let (release, gate) = mpsc::channel::<()>();
        let disk = Disk::start(&dir, &launch, move |state: &Status| {
            let _ = started.send(state.clone());
            let _ = gate.recv();
            Ok(())
        })?;
        let monitor = thread::spawn(move || -> io::Result<_> {
            let mut state = Status::new(&launch);
            state.runtime = Some(RuntimeReport::default());
            let reason = Watch {
                launch: &launch,
                disk: &disk,
                limits: None,
                system: &mut System::new().map_err(io::Error::other)?,
                state: &mut state,
                capture: &Capture::default(),
            }
            .run(&mut child, &mut link)?;
            child.kill()?;
            child.wait()?;
            drop(disk);
            Ok((reason, state))
        });
        Ok(Stage {
            dir: directory,
            server,
            report,
            _endpoint: endpoint,
            input,
            writes,
            release,
            monitor,
        })
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_server_that_waits_for_the_blocked_disk_itself_is_kept() -> io::Result<()> {
        let mut stage = stage()?;
        let first = stage.writes.recv().map_err(io::Error::other)?;
        assert!(!first.ready);
        for _ in 0..5 {
            stage.report.metrics.tick_count += 1;
            stage.server.report(&stage.report).await?;
        }
        // The only thread of the server waits for the disk, for longer than
        // the health window. This silence is the case, not a wait for it.
        thread::sleep(Health::LIMIT + Duration::from_secs(2));
        stage.report.metrics.tick_count += 1;
        stage.server.report(&stage.report).await?;
        // The disk works again. A silent server now has no excuse.
        drop(stage.release);
        let (reason, _) = stage
            .monitor
            .join()
            .map_err(|_| io::Error::other("monitor"))??;
        assert_eq!(reason, "health_timeout");
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_blocked_disk_does_not_keep_the_server_waiting() -> io::Result<()> {
        let Stage {
            dir,
            mut server,
            mut report,
            _endpoint,
            input,
            writes,
            release,
            monitor,
        } = stage()?;
        // The first sample is stuck from here on.
        let first = writes.recv().map_err(io::Error::other)?;
        assert!(!first.drained);
        for _ in 0..5 {
            report.metrics.tick_count += 1;
            server.report(&report).await?;
        }
        // A stop still arrives, and so does the closed admission.
        File::create_new(dir.path().join("stop"))?;
        while !server.draining() {
            report.metrics.tick_count += 1;
            server.report(&report).await?;
        }
        report.phase = RuntimePhase::Draining;
        server.report(&report).await?;
        assert!(writes.try_recv().is_err(), "no write ends before the first");
        // The disk recovers. The newest state follows the stuck one.
        release.send(()).map_err(io::Error::other)?;
        let next = writes.recv().map_err(io::Error::other)?;
        assert!(next.drained || !next.ready);
        drop(release);
        drop(input);
        let (reason, state) = monitor.join().map_err(|_| io::Error::other("monitor"))??;
        assert_eq!(reason, "process_exit");
        assert!(state.drained);
        Ok(())
    }

    #[test]
    fn stop_before_claim_cancels_once_even_after_replay() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("attempt");
        fs::create_dir(&dir)?;
        serde_json::to_writer(File::create_new(dir.join("launch.json"))?, &launch()?)?;
        File::create_new(dir.join("stop"))?;
        supervise(&dir)?;
        fs::remove_file(dir.join("stop"))?;
        supervise(&dir)?;
        assert!(
            status(&dir)?
                .is_some_and(|s| { s.exit.as_deref() == Some("cancelled") && s.pid.is_none() })
        );
        Ok(())
    }
}
