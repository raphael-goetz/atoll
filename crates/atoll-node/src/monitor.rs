//! A detached monitor owns the original Child handle, output pipes and exit
//! status. The agent can reconnect without sending a signal to a recycled PID.

mod limits;
mod logs;

use std::{
    fs::{self, File, TryLockError},
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{self, Child, Command, ExitStatus, Stdio},
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

use atoll_control::{Resources, RuntimeOutcome, RuntimePhase, RuntimeReport, RuntimeRequirements};
use atoll_types::InstanceId;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

use crate::runtime::MonitorLink;
use limits::Limits;
use logs::Capture;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Launch {
    pub executable: PathBuf,
    pub port: u16,
    pub generation: u64,
    pub instance: InstanceId,
    /// Absent only for monitors launched before authenticated registration.
    pub requirements: Option<RuntimeRequirements>,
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
}

impl Status {
    fn new(launch: &Launch) -> Self {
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
        self.publish(directory)
    }

    fn live_child(&self) -> io::Result<bool> {
        let (Some(pid), Some(birth)) = (self.pid, self.started_at) else {
            return Ok(false);
        };
        let pid = Pid::from_u32(pid);
        let mut system = System::new().map_err(io::Error::other)?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        Ok(system.process(pid).is_some_and(|child| {
            child.parent() == Some(Pid::from_u32(self.monitor_pid))
                && child.start_time() == birth
                && !matches!(child.status(), ProcessStatus::Zombie | ProcessStatus::Dead)
        }))
    }
}

/// A live monitor holds the lock for the entire lifetime of its child. A
/// missing monitor and ambiguous child ownership must never authorize a spawn.
pub(crate) fn status(directory: &Path) -> io::Result<Option<Status>> {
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
                // A suspended monitor or failed disk must not preserve old
                // readiness indefinitely. Samples normally arrive every second.
                snapshot.ready &= file
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age < Duration::from_secs(5));
            }
            Err(TryLockError::Error(e)) => return Err(e),
            Ok(()) => {
                // The monitor may have published an exit just after our read.
                snapshot = serde_json::from_reader(File::open(path)?)?;
                if snapshot.exit.is_none() {
                    // This claim remains reserved. Report the missing process
                    // proof and keep supervising independently verified siblings.
                    tracing::warn!(instance = %snapshot.instance, generation = snapshot.generation,
                        "lost monitor, withholding readiness and replacement until exit is confirmed");
                    snapshot.pid = None;
                    snapshot.ready = false;
                    snapshot.limits_enforced = false;
                }
            }
        }
    }
    Ok(Some(snapshot))
}

impl Launch {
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
            .env("ATOLL_RUNTIME_LINK", "1")
            .env("TOKIO_WORKER_THREADS", &workers)
            .env("RAYON_NUM_THREADS", &workers);
        command
    }

    fn spawn(&self, directory: &Path) -> io::Result<Child> {
        let mut command = if self.cgroup_root.is_some() {
            let mut helper = Command::new(std::env::current_exe()?);
            helper
                .env_clear()
                .args(["node", "exec-server", "--directory"])
                .arg(directory);
            helper
        } else {
            self.server(directory)
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }
}

/// Internal Linux helper. Join the prepared cgroup before replacing this
/// process with the server, without running a pre-exec callback after fork.
pub fn exec_server(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    if cfg!(target_os = "linux") {
        use std::os::unix::process::CommandExt;

        let launch = Launch::read(directory)?;
        if let Err(error) = launch.join() {
            File::create_new(directory.join("limits_failed"))?;
            return Err(error);
        }
        return Err(launch.server(directory).exec());
    }
    Err(io::Error::other("cgroup v2 requires Linux"))
}

/// Run one generation's detached monitor. Concurrent invocations and retries
/// after an uncertain launch cannot start a second child for this directory.
pub fn supervise(directory: &Path) -> io::Result<()> {
    let launch = Launch::read(directory)?;
    let lease = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("monitor.lock"))?;
    match lease.try_lock() {
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(e)) => return Err(e),
        Ok(()) => {}
    }
    if directory.join("status.json").try_exists()? {
        return Ok(());
    }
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
    let Ok(probe) = TcpListener::bind((Ipv4Addr::LOCALHOST, launch.port)) else {
        return state.finish(directory, "port_busy");
    };
    let Ok(mut link) = MonitorLink::bind(&launch) else {
        return state.finish(directory, "link_setup_failed");
    };
    drop(probe);
    let Ok(mut child) = launch.spawn(directory) else {
        return state.finish(directory, "spawn_failed");
    };
    state.pid = Some(child.id());
    state.limits_enforced = limits.is_some();
    let capture = Arc::new(Capture::default());
    let readers = start_logs(directory, &mut child, &capture, launch.log_bytes);
    let result = if !child
        .stdin
        .take()
        .is_some_and(|pipe| link.bootstrap(pipe, &launch).is_ok())
    {
        Ok("link_setup_failed")
    } else if readers.is_ok() {
        Watch {
            launch: &launch,
            directory,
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
    } else {
        result.unwrap_or("monitor_error")
    };
    state.finish(directory, reason)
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

struct Watch<'a> {
    launch: &'a Launch,
    directory: &'a Path,
    limits: Option<&'a Limits>,
    system: &'a mut System,
    state: &'a mut Status,
    capture: &'a Capture,
}

impl Watch<'_> {
    fn run(&mut self, child: &mut Child, link: &mut MonitorLink) -> io::Result<&'static str> {
        let started = Instant::now();
        let mut last_sample = None;
        let mut last_healthy = None;
        let mut stopping = None;
        let mut requested = false;
        let mut next_probe = started;
        let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, self.launch.port));
        loop {
            if let Some(exit) = child.try_wait()? {
                return Ok(exit_reason(exit, requested, self.state.runtime.as_ref()));
            }
            let now = Instant::now();
            let mut changed = false;
            if !requested && self.directory.join("stop").try_exists()? {
                requested = true;
                self.state.ready = false;
                stopping.get_or_insert(now);
                changed = true;
            }
            match link.poll(
                self.launch,
                self.state.runtime.as_ref(),
                stopping.is_some(),
                now,
            ) {
                Ok(Some(report)) => {
                    changed |= self
                        .state
                        .runtime
                        .as_ref()
                        .is_none_or(|old| old.phase != report.phase);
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
                if !engine_ready {
                    changed |= self.state.ready;
                    self.state.ready = false;
                } else if now >= next_probe {
                    let ready =
                        TcpStream::connect_timeout(&endpoint, Duration::from_millis(100)).is_ok();
                    if ready {
                        if last_healthy.is_none()
                            && let Some(limits) = self.limits
                            && limits.apply(self.launch.steady).is_err()
                        {
                            return Ok("limits_failed");
                        }
                        last_healthy = Some(now);
                    }
                    changed |= ready != self.state.ready;
                    self.state.ready = ready;
                    next_probe = now + Duration::from_millis(if ready { 1000 } else { 100 });
                }
                if let Some(last) = last_healthy {
                    if now.duration_since(last) >= Duration::from_secs(5) {
                        return Ok("health_timeout");
                    }
                } else if started.elapsed().as_millis() >= u128::from(self.launch.startup_ms) {
                    return Ok("startup_timeout");
                }
            }
            if changed
                || last_sample.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1))
            {
                self.sample(child);
                self.state.logs(self.capture);
                // A transient status-write failure must not stop a working server.
                if self.state.publish(self.directory).is_err() {
                    tracing::warn!(instance = %self.launch.instance, "could not publish process sample");
                }
                last_sample = Some(now);
            }
            thread::sleep(Duration::from_millis(25));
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
            generation: 1,
            requirements: Some(RuntimeRequirements::default()),
            startup: Resources::default(),
            steady: Resources::default(),
            grace_ms: 100,
            startup_ms: 100,
            log_bytes: 4096,
            cgroup_root: None,
        })
    }

    #[test]
    fn recycled_pid_and_abandoned_claim_cannot_be_adopted() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let dir = directory.path();
        let lease = File::create_new(dir.join("monitor.lock"))?;
        lease.lock()?;
        let mut state = Status::new(&launch()?);
        state.pid = Some(process::id());
        state.started_at = Some(1);
        state.ready = true;
        state.publish(dir)?;
        assert!(status(dir)?.is_some_and(|s| !s.ready && s.pid.is_none()));
        drop(lease);
        assert!(status(dir)?.is_some_and(|s| !s.ready && s.pid.is_none() && s.exit.is_none()));
        state.finish(dir, "process_exit")?;
        assert!(status(dir)?.is_some_and(|s| s.exit.is_some()));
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
