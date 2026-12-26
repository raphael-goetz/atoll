//! Deliver a complete snapshot to an already registered generation. Only
//! the agent publishes the request, after rechecking the latest assignment.
//! A transfer that loses that race can write only its own staging directory.

use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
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

fn stage_path(release: ReleaseId) -> PathBuf {
    PathBuf::from("reload").join(release.to_string())
}

impl Reload {
    /// Server working directory relative path, derived only from a typed ID.
    pub fn directory(&self) -> PathBuf {
        stage_path(self.release)
    }

    pub(crate) fn read(path: &Path) -> Option<Self> {
        let metadata = path.symlink_metadata().ok()?;
        if !metadata.is_file() || metadata.len() > LIMIT as u64 {
            return None;
        }
        serde_json::from_reader(fs::File::open(path).ok()?.take(LIMIT as u64)).ok()
    }
}

/// A change to any of these values merits an immediate heartbeat.
#[derive(Eq, PartialEq)]
pub(super) struct Ready {
    players: u32,
    arena: Option<u64>,
    release: Option<ReleaseId>,
    rejected: Option<ReleaseId>,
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
            release: report.release,
            rejected: report.reload_failure.as_ref().map(|r| r.release),
        }
    }
}

pub(super) struct Transfer {
    pub(super) target: ReleaseId,
    expected: ReleaseId,
    worker: JoinHandle<Result<ReloadSource, content::ContentError>>,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl Agent {
    pub(super) async fn reload(&mut self, work: &Work, report: &RuntimeReport) {
        let (Some(expected), Some(release)) = (report.release, work.manifest.content_release)
        else {
            return;
        };
        if !report.capabilities.contains(RELOAD_CAPABILITY) {
            return;
        }
        let a = &work.assignment;
        let key = (a.id, a.generation);
        let root = self.processes.directory(work);
        let path = root.join(FILE);
        if let Some(request) = Reload::read(&path) {
            if (request.instance, request.generation) == key
                && request.release == release
                && request.expected == expected
            {
                return;
            }
            // Withdraw an obsolete instruction before offering another.
            if let Err(error) = fs::remove_file(&path) {
                warn!(instance = %a.id, %error, "could not withdraw content update");
                return;
            }
            let old = root.join(request.directory());
            if let Ok(trash) = tempfile::tempdir_in(&root)
                && fs::rename(old, trash.path().join("old")).is_ok()
            {
                tokio::task::spawn_blocking(move || {
                    if let Err(error) = trash.close() {
                        warn!(%error, "could not remove the previous content staging directory");
                    }
                });
            }
        }
        if expected == release {
            self.reloads.remove(&key);
            return;
        }
        let transfer = self.reloads.entry(key).or_insert_with(|| {
            let client = self.client.clone();
            let limit = Duration::from_millis(self.config.supervision.startup_ms);
            let network = self.config.network_id;
            let data = root.join(stage_path(release));
            let work = work.clone();
            let filling = self.filling.clone();
            Transfer {
                expected,
                target: release,
                worker: tokio::spawn(async move {
                    let _one = filling.lock().await;
                    content::stage(Control::new(client, limit), network, work, data).await
                }),
            }
        });
        if transfer.expected != expected || transfer.target != release {
            self.reloads.remove(&key);
            return;
        }
        if !transfer.worker.is_finished() {
            return;
        }
        let source = match (&mut transfer.worker).await {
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
