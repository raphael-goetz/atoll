//! Deliver a complete snapshot to an already registered generation. Only
//! the agent publishes the request, after rechecking the latest assignment.
//! A transfer that loses that race can write only its own staging directory.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use atoll_control::{RELOAD_CAPABILITY, RuntimeReport, Work};
use atoll_store::BlobId;
use atoll_types::{InstanceId, ReleaseId};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tracing::warn;

use crate::{Agent, content, local, transfer::Control};

pub(crate) const FILE: &str = "reload.json";
pub(crate) const LIMIT: usize = 4096;

/// Non-secret, trusted pins delivered by the generation's monitor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReloadSource {
    /// Environment of the new release.
    pub environment: String,
    /// Projection of the server consumer.
    pub projection: BlobId,
    /// Optional Java build manifest digest.
    pub manifest: Option<BlobId>,
    /// Release requirements to verify again before activation.
    pub capabilities: BTreeSet<String>,
}

/// One generation-fenced live update, or its public staging failure.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reload {
    /// Registered process.
    pub instance: InstanceId,
    /// Registered lifetime.
    pub generation: u64,
    /// Only this active release can be replaced.
    pub expected: ReleaseId,
    /// The new assignment.
    pub release: ReleaseId,
    /// Verified pins or a public rejection.
    pub source: Result<ReloadSource, String>,
}

pub(crate) const LIVE_CACHE: &str = "kraken-live-v1";

fn stage_path(release: ReleaseId) -> PathBuf {
    content::data_dir(Path::new(""))
        .join(LIVE_CACHE)
        .join(release.to_string())
}

/// Locate the exact assigned release on a managed restart. Both the node
/// and server verify its contents again. Earlier startup caches live at
/// the root of the data directory.
pub fn managed_content_dir(data: &Path, pin: Option<ReleaseId>) -> PathBuf {
    pin.map(|pin| data.join(LIVE_CACHE).join(pin.to_string()))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| data.to_owned())
}

// Keep the serving cache and the candidate. A canceled or interrupted
// transfer can leave a partial directory. Only prune our own typed names
// and only while holding the permit of this server's cache.
fn prune(data: &Path, active: ReleaseId, candidate: ReleaseId) -> io::Result<()> {
    let directory = data.join(LIVE_CACHE);
    // The running server can write here. Never follow a link it left.
    if fs::symlink_metadata(&directory).is_ok_and(|entry| !entry.is_dir()) {
        fs::remove_file(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let Ok(release) = entry.file_name().to_string_lossy().parse::<ReleaseId>() else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            fs::remove_file(entry.path())?;
        } else if release != active && release != candidate {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

impl Reload {
    /// Server working directory relative path, derived only from a typed ID.
    pub fn directory(&self) -> PathBuf {
        stage_path(self.release)
    }

    pub(crate) fn read(path: &Path) -> Option<Self> {
        match Instruction::read(path)? {
            Instruction::Offer(offer) => Some(offer),
            Instruction::Withdraw { .. } => None,
        }
    }
}

/// One atomic file and one ordered reply. Replacing an offer with a
/// withdrawal also prevents a later sample from reissuing that offer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Instruction {
    Offer(Reload),
    Withdraw {
        instance: InstanceId,
        generation: u64,
        serving: ReleaseId,
        cursor: u64,
    },
}

impl Instruction {
    pub(crate) fn expected(&self) -> ReleaseId {
        match self {
            Self::Offer(r) => r.expected,
            Self::Withdraw { serving, .. } => *serving,
        }
    }

    pub(crate) fn valid_for(&self, key: (InstanceId, u64)) -> bool {
        match self {
            Self::Offer(r) => (r.instance, r.generation) == key && r.expected != r.release,
            Self::Withdraw {
                instance,
                generation,
                cursor,
                ..
            } => (*instance, *generation) == key && *cursor != 0,
        }
    }

    pub(crate) fn read(path: &Path) -> Option<Self> {
        let metadata = path.symlink_metadata().ok()?;
        if !metadata.is_file() || metadata.len() > LIMIT as u64 {
            return None;
        }
        serde_json::from_reader(fs::File::open(path).ok()?.take(LIMIT as u64)).ok()
    }
}

/// A change to any of these values merits an immediate heartbeat: a player, a
/// command receipt or a completed capture, not every profiling sample.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Ready {
    players: u32,
    pub(super) arena: Option<u64>,
    pub(super) dev: Option<(u64, bool)>,
    release: Option<ReleaseId>,
    rejected: Option<ReleaseId>,
    withdrawn: Option<u64>,
}

impl From<&RuntimeReport> for Ready {
    fn from(report: &RuntimeReport) -> Self {
        Self {
            players: report.metrics.players,
            arena: report
                .arena
                .as_ref()
                .and_then(|a| a.last_command)
                .map(|a| a.sequence),
            dev: report
                .dev
                .as_ref()
                .map(|d| (d.sequence, d.profile.as_ref().is_some_and(|p| p.active))),
            release: report.release,
            rejected: report.reload_failure.as_ref().map(|r| r.release),
            withdrawn: report.withdrawn,
        }
    }
}

pub(super) struct Transfer {
    pub(super) target: ReleaseId,
    expected: ReleaseId,
    worker: Worker,
}

enum Worker {
    Backoff(Instant),
    Staging(JoinHandle<Result<ReloadSource, content::ContentError>>),
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if let Worker::Staging(worker) = &self.worker {
            worker.abort();
        }
    }
}

const RETRY_DELAY: Duration = Duration::from_secs(5);

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// A healthy process can still be preparing a canceled offer. Never confirm
/// the withdrawal from a cached source report while that file can be read by
/// the monitor. Keep the accepting phase and the actual serving pin intact.
pub(super) fn guard_withdrawal(
    path: &Path,
    assigned: Option<ReleaseId>,
    report: &mut RuntimeReport,
) {
    let Some(pin) = assigned.filter(|pin| report.release == Some(*pin)) else {
        return;
    };
    if report.reload_failure.is_some()
        || !report.capabilities.contains(RELOAD_CAPABILITY)
        || absent(path)
    {
        return;
    }
    // A just-installed request cannot install again. If we cannot read the
    // instruction, even the requested pin is not yet safe to confirm.
    let release = match Instruction::read(path) {
        Some(Instruction::Withdraw { .. }) => return,
        Some(Instruction::Offer(offer)) if offer.expected != pin || offer.release == pin => return,
        Some(Instruction::Offer(offer)) => offer.release,
        None => pin,
    };
    report.reload_failure = Some(atoll_control::ReloadFailure {
        release,
        message: "The node could not confirm withdrawal of a pending content update.".into(),
    });
}

/// Return the serving pin only when we may stage an offer. The agent polls
/// before each pass. A confirmed forward rejection changes that poll back
/// to the serving pin. If control still asks for the rejected release it is
/// restoring a previous pin, so withdraw the failed offer and try again.
fn source_for_transfer(
    path: &Path,
    key: (InstanceId, u64),
    target: ReleaseId,
    report: &RuntimeReport,
    confirmed: Option<&Ready>,
    transfers: &mut HashMap<(InstanceId, u64), Transfer>,
    now: Instant,
) -> io::Result<Option<ReleaseId>> {
    let Some(expected) = report.release else {
        return Ok(None);
    };
    if expected == target {
        transfers.remove(&key);
        // Withdraw even an unreadable file: an I/O error here does not mean
        // the monitor has stopped seeing a previously published request.
        if !absent(path) {
            fs::remove_file(path)?;
        }
        return Ok(None);
    }
    if let Some(request) = Reload::read(path) {
        if (request.instance, request.generation) == key
            && request.release == target
            && request.expected == expected
        {
            let rejected = report
                .reload_failure
                .as_ref()
                .is_some_and(|f| f.release == target)
                && confirmed
                    .is_some_and(|r| r.release == Some(expected) && r.rejected == Some(target));
            if !rejected {
                return Ok(None);
            }
            fs::remove_file(path)?;
            transfers.insert(
                key,
                Transfer {
                    target,
                    expected,
                    worker: Worker::Backoff(now + RETRY_DELAY),
                },
            );
            return Ok(None);
        }
        fs::remove_file(path)?;
    }
    // Let the runtime observe the withdrawal and control acknowledge that
    // its rejection cleared before offering another copy of the same pin.
    if report.reload_failure.is_some() || confirmed.is_some_and(|r| r.rejected.is_some()) {
        return Ok(None);
    }
    if let Some(transfer) = transfers.get(&key)
        && let Worker::Backoff(until) = &transfer.worker
    {
        if transfer.target == target && transfer.expected == expected && now < *until {
            return Ok(None);
        }
        transfers.remove(&key);
    }
    Ok(Some(expected))
}

impl Agent {
    pub(super) async fn reload(&mut self, work: &Work, report: &RuntimeReport) {
        let Some(release) = work.manifest.content_release else {
            return;
        };
        if !report.capabilities.contains(RELOAD_CAPABILITY) {
            return;
        }
        let a = &work.assignment;
        let key = (a.id, a.generation);
        let root = self.processes.directory(work);
        let path = root.join(FILE);
        if let Some(cursor) = work.withdrawal
            && report.release == Some(release)
        {
            self.reloads.remove(&key);
            let instruction = Instruction::Withdraw {
                instance: a.id,
                generation: a.generation,
                serving: release,
                cursor,
            };
            if Instruction::read(&path).as_ref() != Some(&instruction)
                && let Err(error) = local::publish(&path, &instruction)
            {
                warn!(instance = %a.id, %error, "could not withdraw content update");
            }
            return;
        }
        let expected = match source_for_transfer(
            &path,
            key,
            release,
            report,
            self.last_ready.get(&key),
            &mut self.reloads,
            Instant::now(),
        ) {
            Ok(Some(expected)) => expected,
            Ok(None) => return,
            Err(error) => {
                warn!(instance = %a.id, %error, "could not withdraw content update");
                return;
            }
        };
        let transfer = self.reloads.entry(key).or_insert_with(|| {
            let client = self.client.clone();
            let limit = Duration::from_millis(self.config.supervision.startup_ms);
            let network = self.config.network_id;
            let data = root.join(stage_path(release));
            let work = work.clone();
            // Only this server waits for its own cache. A slow or canceled
            // offer never holds up another server's start or update.
            let writing = self.staging.entry(key).or_default().clone();
            Transfer {
                expected,
                target: release,
                worker: Worker::Staging(tokio::spawn(async move {
                    // A canceled task must not let a later transfer race the
                    // cleanup of its directory, even on a slow filesystem.
                    let permit = writing.lock_owned().await;
                    let _one = tokio::task::spawn_blocking(move || {
                        if let Err(error) = prune(&content::data_dir(&root), expected, release) {
                            warn!(%error, "could not prune previous content caches");
                        }
                        permit
                    })
                    .await
                    .map_err(|_| content::ContentError::Rejected("cache worker stopped".into()))?;
                    content::stage(Control::new(client, limit), network, work, data).await
                })),
            }
        });
        if transfer.expected != expected || transfer.target != release {
            self.reloads.remove(&key);
            return;
        }
        let Worker::Staging(worker) = &mut transfer.worker else {
            return;
        };
        if !worker.is_finished() {
            return;
        }
        let source = match worker.await {
            Ok(Ok(source)) => Ok(source),
            Ok(Err(error)) => {
                warn!(instance = %a.id, %release, reason = error.reason(), "live content staging failed");
                Err(match error {
                    content::ContentError::Unavailable(_) => {
                        "The node could not fetch this release."
                    }
                    content::ContentError::Io(_) => "The node could not save this release.",
                    content::ContentError::Rejected(_) => "The node could not verify this release.",
                }
                .to_owned())
            }
            Err(_) => Err("Content preparation stopped.".into()),
        };
        self.reloads.remove(&key);
        let mut request = Reload {
            instance: a.id,
            generation: a.generation,
            expected,
            release,
            source,
        };
        if !serde_json::to_vec(&request).is_ok_and(|bytes| bytes.len() <= LIMIT) {
            request.source = Err("Too many release requirements.".into());
        }
        if let Err(error) = local::publish(&path, &request) {
            // A full disk must not take down this or any other generation.
            warn!(instance = %a.id, %release, %error, "could not publish content update");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejection() -> (Reload, RuntimeReport) {
        let failed = Reload {
            instance: InstanceId::generate(),
            generation: 1,
            expected: ReleaseId::generate(),
            release: ReleaseId::generate(),
            source: Err("Could not save this release.".into()),
        };
        let report = RuntimeReport {
            release: Some(failed.expected),
            reload_failure: Some(atoll_control::ReloadFailure {
                release: failed.release,
                message: "Could not save this release.".into(),
            }),
            ..Default::default()
        };
        (failed, report)
    }

    #[test]
    fn a_stale_or_unreadable_offer_holds_only_the_acknowledgement_until_removed() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let path = root.path().join(FILE);
        let (mut offer, mut runtime) = rejection();
        let key = (offer.instance, offer.generation);
        offer.source = Ok(ReloadSource {
            environment: "dev".into(),
            projection: BlobId::digest(b"projection"),
            manifest: None,
            capabilities: Default::default(),
        });
        runtime.phase = atoll_control::RuntimePhase::Ready;
        runtime.capabilities.insert(RELOAD_CAPABILITY.into());
        runtime.reload_failure = None;
        let sample = |path: &Path| {
            let mut observed = runtime.clone();
            guard_withdrawal(path, runtime.release, &mut observed);
            assert!(observed.phase.accepting());
            assert_eq!(observed.release, Some(offer.expected));
            observed.reload_failure
        };
        let withdraw = || {
            source_for_transfer(
                &path,
                key,
                offer.expected,
                &runtime,
                None,
                &mut HashMap::new(),
                Instant::now(),
            )
        };
        local::publish(&path, &offer)?;
        assert_eq!(sample(&path).unwrap().release, offer.release);
        assert_eq!(sample(&root.path().join("another")), None);
        assert_eq!(withdraw()?, None);
        assert_eq!(sample(&path), None);

        // A directory in place of the file causes a deterministic unlink
        // failure, even for privileged test runners.
        fs::create_dir(&path)?;
        assert!(withdraw().is_err());
        assert!(sample(&path).is_some());
        fs::remove_dir(&path)?;
        local::publish(&path, &offer)?;
        assert_eq!(withdraw()?, None);
        assert_eq!(sample(&path), None);
        Ok(())
    }

    #[test]
    fn a_rejected_forward_offer_is_withdrawn_without_a_retry() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join(FILE);
        let (failed, report) = rejection();
        let key = (failed.instance, failed.generation);
        let mut transfers = HashMap::new();
        let now = Instant::now();
        local::publish(&path, &failed)?;
        // Even a restarted agent must first deliver the rejection.
        assert_eq!(
            source_for_transfer(
                &path,
                key,
                failed.release,
                &report,
                None,
                &mut transfers,
                now
            )?,
            None
        );
        assert_eq!(Reload::read(&path), Some(failed.clone()));
        // Control has rolled back to the serving pin.
        let ready = Ready::from(&report);
        assert_eq!(
            source_for_transfer(
                &path,
                key,
                failed.expected,
                &report,
                Some(&ready),
                &mut transfers,
                now
            )?,
            None
        );
        assert!(!path.exists());
        assert!(transfers.is_empty());
        Ok(())
    }

    #[test]
    fn a_failed_restore_can_retry_after_the_server_and_control_see_the_withdrawal() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let path = root.path().join(FILE);
        let (failed, report) = rejection();
        let key = (failed.instance, failed.generation);
        let mut transfers = HashMap::new();
        let now = Instant::now();
        let later = now + RETRY_DELAY;
        local::publish(&path, &failed)?;
        let mut poll = |report: &RuntimeReport, ready: &Ready, at| {
            source_for_transfer(
                &path,
                key,
                failed.release,
                report,
                Some(ready),
                &mut transfers,
                at,
            )
        };
        let rejected = Ready::from(&report);
        assert_eq!(poll(&report, &rejected, now)?, None);
        assert!(!path.exists());
        let cleared = RuntimeReport {
            reload_failure: None,
            ..report.clone()
        };
        let ready = Ready::from(&cleared);
        assert_eq!(poll(&cleared, &ready, now)?, None);
        assert_eq!(poll(&report, &rejected, later)?, None);
        assert_eq!(poll(&cleared, &rejected, later)?, None);
        assert_eq!(poll(&cleared, &ready, later)?, Some(failed.expected));
        assert!(transfers.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_live_cache_never_redirects_a_transfer() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir()?;
        let (data, other) = (root.path().join("data"), root.path().join("other"));
        let (active, next) = (ReleaseId::generate(), ReleaseId::generate());
        fs::create_dir(&data)?;
        fs::create_dir(&other)?;
        fs::write(other.join("private"), b"private")?;
        symlink(&other, data.join(LIVE_CACHE))?;
        prune(&data, active, next)?;
        assert!(data.join(LIVE_CACHE).symlink_metadata()?.is_dir());
        let candidate = data.join(LIVE_CACHE).join(next.to_string());
        symlink(&other, &candidate)?;
        prune(&data, active, next)?;
        assert!(candidate.symlink_metadata().is_err());
        assert_eq!(fs::read(other.join("private"))?, b"private");
        Ok(())
    }

    #[test]
    fn a_restart_uses_the_serving_pin_even_with_an_interrupted_transfer() -> io::Result<()> {
        let instance = tempfile::tempdir()?;
        let (before, after) = (instance.path().join("1"), instance.path().join("2"));
        fs::create_dir(&before)?;
        fs::create_dir(&after)?;
        let stale = ReleaseId::generate();
        let active = ReleaseId::generate();
        let next = ReleaseId::generate();
        let data = content::data_dir(&after);
        assert_eq!(managed_content_dir(&data, Some(active)), data);
        for id in [stale, active, next] {
            fs::create_dir_all(before.join(stage_path(id)))?;
        }
        fs::write(before.join(stage_path(active)).join("record"), "verified")?;
        fs::create_dir(data.join(LIVE_CACHE).join("unrelated"))?;
        prune(&data, active, next)?;
        assert_eq!(
            fs::read(managed_content_dir(&data, Some(active)).join("record"))?,
            b"verified"
        );
        assert!(!before.join(stage_path(stale)).exists());
        assert!(before.join(stage_path(next)).exists());
        assert!(data.join(LIVE_CACHE).join("unrelated").exists());
        assert_eq!(managed_content_dir(&data, Some(stale)), data);
        Ok(())
    }
}
