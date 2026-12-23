//! The game lab of this host. Every component runs in a child process of its
//! own (`atoll game-probe`), which gets a private directory, no environment
//! and a deadline, and can only answer with a bounded report.

pub(crate) mod probe;
pub(crate) mod project;
mod simulation;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read},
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
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{ApiError, ErrorCode, OperationId};
use atoll_world::MapStore;

use probe::{COMPONENT, Job, Line, WORLD};

/// Longest start of one match when a component is pushed.
const CHECK: Duration = Duration::from_secs(45);
/// Longest test, with its simulation and the round on a server.
const TEST: Duration = Duration::from_secs(20 * 60);
/// Most bytes a child may write to its output.
const OUTPUT: u64 = 1024 * 1024;
/// Finished runs that are kept until their job has read them.
const KEPT: usize = 32;

#[cfg(feature = "embed-games")]
const EMBEDDED: &[(&str, &str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/games.rs"));

type Runs = Arc<Mutex<BTreeMap<OperationId, Progress>>>;

struct HostLab {
    exe: PathBuf,
    store: Store,
    runtime: BlobId,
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
    Ok(Lab(Arc::new(HostLab {
        exe,
        store: store.clone(),
        runtime,
        runs: Runs::default(),
        testing: Arc::default(),
        checking: Mutex::default(),
    })))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GameLab for HostLab {
    fn runtime(&self) -> Runtime {
        Runtime {
            pin: self.runtime,
            version: concat!(env!("CARGO_PKG_VERSION"), "+", env!("ATOLL_BUILD_REVISION")),
        }
    }

    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError> {
        shipped(template.name())
    }

    fn check(&self, manifest: &GuestManifest, component: Vec<u8>) -> Result<(), ApiError> {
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
        let finding = watch(&self.exe, dir.path(), CHECK, |_| ()).map_err(failed)?;
        if finding.startup.passed {
            return Ok(());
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
                    .find(|(_, run)| matches!(run, Progress::Done(_)))
                    .map(|(id, _)| *id)
                else {
                    return Err(ApiError::new(
                        ErrorCode::RateLimited,
                        "Too many game tests are waiting",
                    ));
                };
                runs.remove(&old);
            }
            runs.insert(id, Progress::Running(1));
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
                let finding = test(&exe, &store, trial, |percent| {
                    lock(&runs).insert(id, Progress::Running(percent));
                })
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "a game test could not run");
                    Finding::failed("the test could not run on this host", None)
                });
                lock(&runs).insert(id, Progress::Done(Box::new(finding.bounded())));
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
        lock(&self.runs).get(&id).cloned()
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
        fs::read(Path::new("target/games").join(format!("{name}.wasm"))).map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "This build carries no game templates",
            )
            .with_guidance("Run `cargo xtask games` and start Atoll in the repository.")
        })
    }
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
    progress: impl FnMut(u8),
) -> anyhow::Result<Finding> {
    let dir = tempfile::tempdir()?;
    let component = store.blobs().get(trial.component)?;
    MapStore::new(store.clone()).export(trial.world, &dir.path().join(WORLD))?;
    let job = Job::Play {
        manifest: trial.manifest,
        scenario: trial.scenario,
        seed: trial.seed,
    };
    prepare(dir.path(), &job, &component)?;
    watch(exe, dir.path(), TEST, progress)
}

/// Run a prepared directory in a child process and end it at the deadline.
fn watch(
    exe: &Path,
    dir: &Path,
    limit: Duration,
    mut progress: impl FnMut(u8),
) -> anyhow::Result<Finding> {
    let deadline = Instant::now() + limit;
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
        for line in BufReader::new(output.take(OUTPUT)).lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let finding = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match incoming.recv_timeout(left) {
            Ok(line) => match serde_json::from_str::<Line>(&line) {
                Ok(Line::Progress(percent)) => progress(percent),
                Ok(Line::Done(finding)) => break *finding,
                Err(_) => {
                    break Finding::failed("the game process answered nonsense", None);
                }
            },
            Err(RecvTimeoutError::Timeout) => {
                break Finding::failed(
                    "the run did not end in time",
                    Some(format!("time: {} seconds", limit.as_secs())),
                );
            }
            Err(RecvTimeoutError::Disconnected) => {
                break Finding::failed("the game process stopped", None);
            }
        }
    };
    drop(incoming);
    // A finished child is gone already, and killing it again is no error.
    let _ = child.kill();
    child.wait().context("ending the game process")?;
    let _ = reader.join();
    Ok(finding)
}
