//! The game lab of this host. Every component runs in a child process of its
//! own (`atoll game-probe`), which gets a private directory, no environment
//! and a deadline, and can only answer with a bounded report.

pub(crate) mod probe;
pub(crate) mod project;
mod simulation;

use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use anyhow::Context as _;
use atoll_ops::games::{Finding, GameLab, GuestManifest, Lab, Progress, Runtime, Template, Trial};
use atoll_store::{Storage, Store};
use atoll_types::{ApiError, ErrorCode, OperationId};
use atoll_world::MapStore;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use probe::{COMPONENT, Job, Line, WORLD};

/// Longest start of one match when a component is pushed.
const CHECK: Duration = Duration::from_secs(45);
/// Longest test, with its simulation and the round on a server.
const TEST: Duration = Duration::from_secs(20 * 60);
/// Most bytes a child may write to its output.
const OUTPUT: u64 = 1024 * 1024;
/// Most resident memory of a child, with its compiler and its server.
const MEMORY: u64 = 2 * 1024 * 1024 * 1024;
/// Time between two looks at a child.
const LOOK: Duration = Duration::from_millis(200);
/// A run that its job has not asked for this long is ended.
const FORGOTTEN: Duration = Duration::from_secs(120);
/// Finished runs that are kept until their job has read them.
const KEPT: usize = 32;

#[cfg(feature = "embed-games")]
const EMBEDDED: &[(&str, &str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/games.rs"));

struct Run {
    progress: Progress,
    asked: Instant,
}

type Runs = Arc<Mutex<BTreeMap<OperationId, Run>>>;

/// Record progress. False once the run is cancelled or nobody asks for it.
fn wanted(runs: &Runs, id: OperationId, percent: Option<u8>) -> bool {
    let mut runs = lock(runs);
    let Some(run) = runs.get_mut(&id) else {
        return false;
    };
    if run.asked.elapsed() > FORGOTTEN {
        runs.remove(&id);
        return false;
    }
    if let Some(percent) = percent {
        run.progress = Progress::Running(percent);
    }
    true
}

struct HostLab {
    exe: PathBuf,
    store: Store,
    runtime: Runtime,
    runs: Runs,
    /// One test at a time.
    testing: Arc<Mutex<()>>,
    checking: Mutex<()>,
}

/// The lab of an installation that runs its servers from this executable.
pub(crate) fn lab(store: &Store) -> Result<Lab, ApiError> {
    let exe = std::env::current_exe()
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot find this executable"))?;
    let runtime = store
        .blobs()
        .put(atoll_node::LOCAL_RUNTIME)
        .map_err(atoll_store::Error::from)?;
    let runtime = Runtime {
        pin: runtime,
        version: version(&exe)?,
    };
    Ok(Lab(Arc::new(HostLab {
        exe,
        store: store.clone(),
        runtime,
        runs: Runs::default(),
        testing: Arc::default(),
        checking: Mutex::default(),
    })))
}

/// A revision can cover several locally modified executables.
fn version(exe: &Path) -> Result<String, ApiError> {
    version_for(exe, env!("ATOLL_BUILD_REVISION"))
}

fn version_for(exe: &Path, revision: &str) -> Result<String, ApiError> {
    let mut hash = blake3::Hasher::new();
    fs::File::open(exe)
        .and_then(|mut file| io::copy(&mut file, &mut hash))
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot read this executable"))?;
    let hex = hash.finalize().to_hex();
    let id = &hex.as_str()[..16];
    let build = if revision == "unknown" {
        id.to_owned()
    } else {
        format!("{revision}-{id}")
    };
    Ok(format!("{}+{build}", env!("CARGO_PKG_VERSION")))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GameLab for HostLab {
    fn runtime(&self) -> Runtime {
        self.runtime.clone()
    }

    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError> {
        shipped(template.name())
    }

    fn check(&self, manifest: &GuestManifest, component: Vec<u8>) -> Result<Vec<String>, ApiError> {
        let _one = self.checking.try_lock().map_err(|_| {
            ApiError::new(
                ErrorCode::RateLimited,
                "Another component is being checked. Try again in a moment",
            )
        })?;
        let failed = |error: anyhow::Error| {
            tracing::warn!(%error, "cannot check a game component");
            ApiError::new(ErrorCode::Unavailable, "Cannot check the component")
        };
        let dir = tempfile::tempdir()
            .context("creating a private directory")
            .map_err(failed)?;
        let job = Job::Check {
            manifest: manifest.clone(),
        };
        prepare(dir.path(), &job, &component).map_err(failed)?;
        let finding = watch(&self.exe, dir.path(), CHECK, MEMORY, |_| true).map_err(failed)?;
        if finding.startup.passed {
            return Ok(finding.timeline.into_iter().map(|m| m.text).collect());
        }
        let mut error = ApiError::new(
            ErrorCode::InvalidInput,
            format!(
                "The component does not start here: {}",
                finding.startup.detail
            ),
        );
        error.details = serde_json::json!({"path": "/upload", "limit": finding.limit});
        Err(error)
    }

    fn start(&self, id: OperationId, trial: Trial) -> Result<(), ApiError> {
        {
            let mut runs = lock(&self.runs);
            if runs.contains_key(&id) {
                return Ok(());
            }
            // IDs sort by time, so the oldest finished run goes first.
            while runs.len() >= KEPT {
                let Some(old) = runs
                    .iter()
                    .find(|(_, run)| matches!(run.progress, Progress::Done(_)))
                    .map(|(id, _)| *id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::RateLimited,
                        "Too many game tests are waiting",
                    ));
                };
                runs.remove(&old);
            }
            runs.insert(
                id,
                Run {
                    progress: Progress::Running(1),
                    asked: Instant::now(),
                },
            );
        }
        let (exe, store, runs, testing) = (
            self.exe.clone(),
            self.store.clone(),
            self.runs.clone(),
            self.testing.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("game-test".into())
            .spawn(move || {
                let _one = lock(&testing);
                if !wanted(&runs, id, None) {
                    return;
                }
                let finding = test(&exe, &store, trial, |percent| wanted(&runs, id, percent))
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "a game test could not run");
                        Finding::failed("the test could not run on this host", None)
                    });
                if let Some(run) = lock(&runs).get_mut(&id) {
                    run.progress = Progress::Done(Box::new(finding.bounded()));
                }
            });
        if spawned.is_err() {
            lock(&self.runs).remove(&id);
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "Cannot start a game test",
            ));
        }
        Ok(())
    }

    fn poll(&self, id: OperationId) -> Option<Progress> {
        let mut runs = lock(&self.runs);
        let run = runs.get_mut(&id)?;
        run.asked = Instant::now();
        Some(run.progress.clone())
    }

    fn cancel(&self, id: OperationId) {
        lock(&self.runs).remove(&id);
    }
}

/// The component of a template, checked against the digest that was recorded
/// when Atoll was built. A build from source reads `target/games`.
fn shipped(name: &str) -> Result<Vec<u8>, ApiError> {
    #[cfg(feature = "embed-games")]
    {
        EMBEDDED
            .iter()
            .find(|(known, digest, bytes)| {
                *known == name && blake3::hash(bytes).to_hex().as_str() == *digest
            })
            .map(|(_, _, bytes)| bytes.to_vec())
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "A game template is damaged"))
    }
    #[cfg(not(feature = "embed-games"))]
    {
        built(Path::new("target/games"), name)
    }
}

/// A component that `cargo xtask games` built, with its digest beside it.
#[cfg(any(test, not(feature = "embed-games")))]
fn built(dir: &Path, name: &str) -> Result<Vec<u8>, ApiError> {
    let rebuild = "Run `cargo xtask games` and start Atoll in the repository.";
    let read = |file: String| {
        fs::read(dir.join(file)).map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "This build carries no game templates",
            )
            .with_guidance(rebuild)
        })
    };
    let bytes = read(format!("{name}.wasm"))?;
    let digest = read(format!("{name}.blake3"))?;
    if digest.trim_ascii() != blake3::hash(&bytes).to_hex().as_bytes() {
        return Err(
            ApiError::new(ErrorCode::Unavailable, "A game template is damaged")
                .with_guidance(rebuild),
        );
    }
    Ok(bytes)
}

fn prepare(dir: &Path, job: &Job, component: &[u8]) -> anyhow::Result<()> {
    fs::write(dir.join(probe::JOB), serde_json::to_vec(job)?)?;
    fs::write(dir.join(COMPONENT), component)?;
    Ok(())
}

fn test(
    exe: &Path,
    store: &Store,
    trial: Trial,
    progress: impl FnMut(Option<u8>) -> bool,
) -> anyhow::Result<Finding> {
    let dir = tempfile::tempdir()?;
    let component = store.blobs().get(trial.component)?;
    MapStore::new(store.clone()).export_arena(trial.world, &dir.path().join(WORLD))?;
    let job = Job::from(trial);
    prepare(dir.path(), &job, &component)?;
    watch(exe, dir.path(), TEST, MEMORY, progress)
}

/// Resident memory of a process in bytes. Zero once it has ended.
fn resident(system: &mut System, pid: Pid) -> u64 {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().without_tasks().with_memory(),
    );
    system.process(pid).map_or(0, sysinfo::Process::memory)
}

/// Run a prepared directory in a child process. End it at the deadline, at
/// `memory` bytes, after too much output, or once `wanted` answers no.
fn watch(
    exe: &Path,
    dir: &Path,
    limit: Duration,
    memory: u64,
    mut wanted: impl FnMut(Option<u8>) -> bool,
) -> anyhow::Result<Finding> {
    let deadline = Instant::now() + limit;
    let mut system = System::new().context("reading the memory of processes")?;
    let mut child = Command::new(exe)
        .arg(probe::COMMAND)
        .arg(dir)
        .env_clear()
        .env("TMPDIR", dir)
        .current_dir(dir)
        // The child ends itself when this pipe closes with the host.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting the game process")?;
    let output = child
        .stdout
        .take()
        .context("no output of the game process")?;
    let (lines, incoming) = mpsc::sync_channel(16);
    let reader = std::thread::spawn(move || {
        let mut output = BufReader::new(output.take(OUTPUT));
        for line in output.by_ref().lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
        output.into_inner().limit() == 0
    });
    let pid = Pid::from_u32(child.id());
    let mut looked = Instant::now();
    // `None` if the output ended without an answer.
    let finding = loop {
        let mut percent = None;
        match incoming.recv_timeout(LOOK) {
            Ok(line) => match serde_json::from_str::<Line>(&line) {
                Ok(Line::Progress(done)) => percent = Some(done),
                Ok(Line::Done(finding)) => break Some(*finding),
                Err(_) => break None,
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break None,
        }
        if !wanted(percent) {
            break Some(Finding::failed("the run was cancelled", None));
        }
        if Instant::now() >= deadline {
            break Some(Finding::failed(
                "the run did not end in time",
                Some(format!("time: {} seconds", limit.as_secs())),
            ));
        }
        if looked.elapsed() >= LOOK {
            looked = Instant::now();
            if resident(&mut system, pid) > memory {
                break Some(Finding::failed(
                    "the game process used too much memory",
                    Some(format!("memory: {} MiB", memory >> 20)),
                ));
            }
        }
    };
    drop(incoming);
    // A finished child is gone already, and killing it again is no error.
    let _ = child.kill();
    child.wait().context("ending the game process")?;
    let flooded = reader.join().unwrap_or(false);
    Ok(finding.unwrap_or_else(|| {
        if flooded {
            Finding::failed(
                "the game process wrote too much",
                Some(format!("output: {} MiB", OUTPUT >> 20)),
            )
        } else {
            Finding::failed("the game process stopped without an answer", None)
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_revision_can_have_two_game_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("host");
        fs::write(&exe, b"one").unwrap();
        let first = version_for(&exe, "rev").unwrap();
        assert_eq!(first, version_for(&exe, "rev").unwrap());
        fs::write(&exe, b"two").unwrap();
        assert_ne!(first, version_for(&exe, "rev").unwrap());
    }

    #[test]
    fn a_changed_template_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        assert!(built(dir.path(), "ring").is_err());
        fs::write(dir.path().join("ring.wasm"), "component").unwrap();
        assert!(built(dir.path(), "ring").is_err());
        let digest = format!("{}\n", blake3::hash(b"component").to_hex());
        fs::write(dir.path().join("ring.blake3"), digest).unwrap();
        assert_eq!(built(dir.path(), "ring").unwrap(), b"component");
        fs::write(dir.path().join("ring.wasm"), "other").unwrap();
        assert!(built(dir.path(), "ring").is_err());
    }

    /// A shell script in place of the game process.
    #[cfg(unix)]
    fn run(script: &str, limit: Duration, memory: u64, go_on: bool) -> Finding {
        let dir = tempfile::tempdir().unwrap();
        // `sh game-probe <directory>` reads the script from the directory.
        fs::write(dir.path().join(probe::COMMAND), script).unwrap();
        let begun = Instant::now();
        let finding = watch(Path::new("/bin/sh"), dir.path(), limit, memory, |_| go_on).unwrap();
        assert!(begun.elapsed() < Duration::from_secs(20));
        assert!(!finding.startup.passed);
        finding
    }

    #[test]
    #[cfg(unix)]
    fn a_child_ends_at_its_limits_and_the_report_names_them() {
        let minute = Duration::from_secs(60);
        let wait = "exec sleep 30";
        let late = run(wait, Duration::from_secs(1), MEMORY, true);
        assert_eq!(late.limit.as_deref(), Some("time: 1 seconds"));
        let large = run(wait, minute, 1, true);
        assert_eq!(large.limit.as_deref(), Some("memory: 0 MiB"));
        let loud = run(
            "while :; do echo '{\"progress\":1}'; done",
            minute,
            MEMORY,
            true,
        );
        assert_eq!(loud.limit.as_deref(), Some("output: 1 MiB"));
        assert_eq!(run("exit 1", minute, MEMORY, true).limit, None);
        let cancelled = run(wait, minute, MEMORY, false);
        assert!(cancelled.startup.detail.contains("cancelled"));
    }

    #[test]
    fn a_run_goes_on_only_while_somebody_asks_for_it() {
        let runs = Runs::default();
        let id = OperationId::generate();
        assert!(!wanted(&runs, id, None));
        let run = |asked| Run {
            progress: Progress::Running(1),
            asked,
        };
        lock(&runs).insert(id, run(Instant::now()));
        assert!(wanted(&runs, id, Some(7)));
        assert!(matches!(lock(&runs)[&id].progress, Progress::Running(7)));
        let long_ago = Instant::now().checked_sub(FORGOTTEN * 2).unwrap();
        lock(&runs).insert(id, run(long_ago));
        assert!(!wanted(&runs, id, None));
        assert!(lock(&runs).is_empty());
    }
}
