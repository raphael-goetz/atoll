//! Fetch and verify everything one lifetime needs, in its own task. The
//! supervision loop keeps polling, reporting and sending heartbeats while a
//! transfer runs, so a slow download never costs other servers their lease.
//!
//! A transient control error is retried here until the startup limit. The
//! instance stays in `preparing` meanwhile and keeps its generation.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_client::Client;
use atoll_control::{FetchArtifact, SecretRequest, ServiceSecrets, Work, WorldChange};
use atoll_ops::control::{NODE_ARTIFACT, NODE_MAP, NODE_SECRETS};
use atoll_store::{BlobError, BlobId, BlobStore};
use atoll_types::{ApiError, CallRequest, CallResponse, Cursor, ErrorCode, NetworkId, NodeId};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Serialize, de::DeserializeOwned};
use tokio::{sync::Mutex, task::JoinHandle};
use tracing::warn;

use crate::{
    Error, arena_map, artifacts,
    content::{self, ContentError},
};

/// Authenticated reads that outlast a short control failure.
#[derive(Clone)]
pub(crate) struct Control {
    client: Client,
    until: Instant,
}

// A refusal, a missing object or a changed assignment stays what it is.
fn transient(error: &ApiError) -> bool {
    error.retryable
        || matches!(
            error.code,
            ErrorCode::RateLimited | ErrorCode::Unavailable | ErrorCode::Internal
        )
}

impl Control {
    pub(crate) fn new(client: Client, limit: Duration) -> Self {
        Self {
            client,
            until: Instant::now() + limit,
        }
    }

    /// Repeat transient failures with a doubling pause until the limit.
    pub(crate) async fn read<T: DeserializeOwned>(
        &self,
        name: &str,
        input: &impl Serialize,
    ) -> Result<T, ApiError> {
        Ok(self.page(name, input, None).await?.output)
    }

    /// Every item of a list. The API cuts long ones into pages.
    async fn list<T: DeserializeOwned>(
        &self,
        name: &str,
        input: &impl Serialize,
    ) -> Result<Vec<T>, ApiError> {
        let mut page = self.page::<Vec<T>>(name, input, None).await?;
        let mut items = page.output;
        while let Some(cursor) = page.next_cursor.take() {
            page = self.page(name, input, Some(cursor)).await?;
            items.append(&mut page.output);
        }
        Ok(items)
    }

    async fn page<T: DeserializeOwned>(
        &self,
        name: &str,
        input: &impl Serialize,
        cursor: Option<Cursor>,
    ) -> Result<CallResponse<T>, ApiError> {
        let call = CallRequest {
            input: serde_json::to_value(input)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode a request"))?,
            cursor,
            ..CallRequest::default()
        };
        let mut pause = Duration::from_millis(500);
        loop {
            match self.client.invoke::<T>(name, &call).await {
                Ok(page) => return Ok(page),
                Err(error) if transient(&error) && Instant::now() + pause < self.until => {
                    warn!(operation = name, code = %error.code, "retrying a transfer");
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(10));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// One attempt, for a question that also has a local answer.
    pub(crate) async fn ask<T: DeserializeOwned>(
        &self,
        name: &str,
        input: &impl Serialize,
    ) -> Result<T, ApiError> {
        Ok(self.client.read::<T>(name, input).await?.output)
    }
}

/// Why a lifetime cannot start.
pub(crate) enum Failure {
    /// Report the instance as failed.
    Report {
        reason: &'static str,
        /// Control was away for the whole startup limit. A later lifetime can
        /// succeed, so this one counts against the restart limit.
        retry: bool,
    },
    /// Secret delivery failed. The agent checks the current lifetime before reporting it.
    Secret(ApiError),
    /// Control refused the request. The agent refreshes its assignments.
    Agent(Error),
}

pub(crate) struct Transfer {
    pub(crate) client: Client,
    /// Time for retries, counted from the first request.
    pub(crate) limit: Duration,
    /// Held by the one transfer of this agent that fills the shared cache.
    pub(crate) filling: Arc<Mutex<()>>,
    pub(crate) network_id: NetworkId,
    pub(crate) node_id: NodeId,
    pub(crate) cache: PathBuf,
    pub(crate) directory: PathBuf,
    pub(crate) grace_ms: u64,
    pub(crate) forwarding: Option<PathBuf>,
}

impl Failure {
    // No later attempt can change the outcome.
    fn fixed(reason: &'static str) -> Self {
        Self::Report {
            reason,
            retry: false,
        }
    }
}

pub(super) struct Prepared {
    pub executable: PathBuf,
    pub secrets: ServiceSecrets,
    pub lease: Option<fs::File>,
}

/// Fetch first, then prepare the world on a blocking worker. Keep the actual
/// task's handle in both phases: cancelling a wrapper future would leave the
/// blocking copy running after the node had acknowledged the withdrawal.
pub(crate) struct Running {
    task: JoinHandle<Result<Prepared, Failure>>,
    cancel: Arc<AtomicBool>,
    world: Option<(PathBuf, WorldChange)>,
    local_node: Option<PathBuf>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.task.abort();
    }
}

impl Running {
    /// The result if it arrives within this time. A finished transfer must
    /// not be asked again.
    pub(crate) async fn result(&mut self, wait: Duration) -> Option<Result<Prepared, Failure>> {
        // The all-in-one host backs up assignments before reading the worlds.
        // Defer this change while it holds the node directory exclusively.
        // Never block supervision or delay a withdrawal behind a large backup.
        let lease = if self.world.is_some()
            && let Some(local) = &self.local_node
        {
            if !self.task.is_finished() {
                return None;
            }
            match world_lease(local) {
                Ok(lease) => Some(lease),
                Err(fs::TryLockError::WouldBlock) => return None,
                Err(fs::TryLockError::Error(error)) => {
                    return Some(Err(Failure::Agent(error.into())));
                }
            }
        } else {
            None
        };
        match tokio::time::timeout(wait, &mut self.task).await {
            Err(_) => None,
            Ok(Ok(Ok(mut prepared))) if self.world.is_some() => {
                let (data, change) = self.world.take()?;
                let cancel = self.cancel.clone();
                self.task = tokio::task::spawn_blocking(move || {
                    crate::world::prepare_unless(&data, &change, &|| {
                        cancel.load(Ordering::Acquire)
                    })
                    .map_err(|error| {
                        warn!(
                            reason = error.reason(),
                            "cannot prepare the world for this rollout"
                        );
                        Failure::fixed(error.reason())
                    })?;
                    // Hand the lease to the agent without a gap between the
                    // directory exchange and the acknowledged Ready report.
                    let hold =
                        matches!(change, WorldChange::Restore(_) | WorldChange::RestoreLatest);
                    prepared.lease = lease.filter(|_| hold);
                    Ok(prepared)
                });
                None
            }
            Ok(Ok(result)) => Some(result),
            Ok(Err(_)) => Some(Err(Failure::Agent(Error::Local(io::Error::other(
                "transfer stopped",
            ))))),
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Abort a pending download, or ask a blocking copy to wind down.
    /// Keep its handle until the worker has actually dropped its locks.
    pub(crate) fn cancelled_and_done(&self) -> bool {
        if !self.cancel.swap(true, Ordering::AcqRel) {
            self.task.abort();
        }
        self.task.is_finished()
    }
}

pub(super) fn world_lease(local: &std::path::Path) -> Result<fs::File, fs::TryLockError> {
    let node = fs::File::open(local).map_err(fs::TryLockError::Error)?;
    node.try_lock_shared()?;
    Ok(node)
}

impl Transfer {
    pub(crate) fn spawn(self, work: Work) -> Running {
        let world = work
            .world_change
            .clone()
            .map(|change| (artifacts::data_dir(&self.directory), change));
        Running {
            cancel: Arc::default(),
            local_node: self
                .forwarding
                .as_ref()
                .and_then(|path| path.parent())
                .map(PathBuf::from),
            task: tokio::spawn(async move { self.run(&work).await }),
            world,
        }
    }

    async fn run(&self, work: &Work) -> Result<Prepared, Failure> {
        if work.manifest.check_profile().is_err() {
            return Err(Failure::fixed("invalid_manifest"));
        }
        if work.manifest.distro == "dev" {
            prepare_dev_roots(&self.directory).await.map_err(|error| {
                if error.kind() == io::ErrorKind::PermissionDenied {
                    Failure::fixed("unsafe_instance_path")
                } else {
                    Failure::fixed("staging_failed")
                }
            })?;
        }
        let fetched = match self.fetch(work).await {
            // Waiting for another transfer took none of this one's time.
            Ok(()) => {
                let control = Control::new(self.client.clone(), self.limit);
                self.map(&control, work).await.map(|()| control)
            }
            Err(error) => Err(error),
        };
        let control = fetched.map_err(|error| match error {
            Error::Control(e) if e.code == ErrorCode::NotFound || transient(&e) => {
                Failure::Report {
                    reason: "artifact_unavailable",
                    retry: transient(&e),
                }
            }
            Error::Control(e) if e.code == ErrorCode::InvalidInput => {
                Failure::fixed("invalid_manifest")
            }
            Error::Control(_) => Failure::Agent(error),
            _ => Failure::fixed("artifact_corrupt"),
        })?;
        fs::create_dir_all(&self.directory).map_err(|e| Failure::Agent(e.into()))?;
        let executable = artifacts::prepare(
            &self.cache,
            &self.directory,
            work,
            self.grace_ms,
            self.forwarding.as_deref(),
        )
        .map_err(|error| Failure::fixed(error.reason()))?;
        // Provision the pinned content release before the server can start.
        let provisioned = content::provision(&control, self.network_id, work, &self.directory)
            .await
            .map_err(|error| {
                // The assignment changed meanwhile. That is no failure.
                if let ContentError::Unavailable(e) = &error
                    && e.code == ErrorCode::Conflict
                {
                    return Failure::Agent(Error::Control(e.clone()));
                }
                warn!(instance = %work.assignment.id, reason = error.reason(), code = ?error.code(), "content release not provisioned");
                Failure::Report {
                    reason: error.reason(),
                    retry: matches!(&error, ContentError::Unavailable(e) if transient(e)),
                }
            })?;
        content::configure(&self.directory, provisioned.as_ref())
            .map_err(|_| Failure::fixed("invalid_configuration"))?;
        // Fetch only after staging, outside the shared cache lock. A slow
        // reply must not keep another assignment from renewing its lease.
        let secrets = if work.manifest.secrets.is_empty() {
            ServiceSecrets::new()
        } else {
            let request = SecretRequest {
                network_id: self.network_id,
                node_id: self.node_id,
                instance_id: work.assignment.id,
                generation: work.assignment.generation,
            };
            control
                .ask(NODE_SECRETS, &request)
                .await
                .map_err(Failure::Secret)?
        };
        Ok(Prepared {
            executable,
            secrets,
            lease: None,
        })
    }

    async fn fetch(&self, work: &Work) -> Result<(), Error> {
        let objects = BlobStore::open(&self.cache).map_err(|_| Error::Inventory)?;
        let missing = |digest| {
            let objects = artifacts::for_pin(&objects, work.manifest.runtime_digest, digest);
            match objects.verify(digest) {
                Ok(()) => Ok(false),
                Err(BlobError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(_) => Err(Error::Assignment),
            }
        };
        let mut wanted = Vec::new();
        for digest in work.manifest.retained_blobs() {
            if missing(digest)? {
                wanted.push(digest);
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        // Replicas share their artifacts. Whoever waited here usually finds
        // them in the cache, and its retry limit starts only now.
        let _filling = self.filling.lock().await;
        let control = Control::new(self.client.clone(), self.limit);
        for digest in wanted {
            if !missing(digest)? {
                continue;
            }
            let objects = artifacts::for_pin(&objects, work.manifest.runtime_digest, digest);
            let encoded: String = control
                .read(NODE_ARTIFACT, &self.request(work, digest))
                .await?;
            let bytes = STANDARD.decode(encoded).map_err(|_| Error::Assignment)?;
            if BlobId::digest(&bytes) != digest
                || objects.put(&bytes).map_err(|_| Error::Inventory)? != digest
            {
                return Err(Error::Assignment);
            }
        }
        Ok(())
    }

    fn request(&self, work: &Work, digest: BlobId) -> FetchArtifact {
        FetchArtifact {
            network_id: self.network_id,
            node_id: self.node_id,
            instance_id: work.assignment.id,
            generation: work.assignment.generation,
            digest,
        }
    }

    // A map goes to this instance's own directory, not to the cache.
    async fn map(&self, control: &Control, work: &Work) -> Result<(), Error> {
        if let Some(digest) = work.manifest.map
            && matches!(work.manifest.distro.as_str(), "lobby" | "arena" | "dev")
        {
            let objects: Vec<String> = control.list(NODE_MAP, &self.request(work, digest)).await?;
            fs::create_dir_all(&self.directory)?;
            arena_map::stage(&self.directory, objects)?;
        }
        Ok(())
    }
}

// Inspect reused files before staging maps, games or content. Landlock
// restricts the server later, not the agent doing the staging, and an
// existing hard link would already be inside both trees.
async fn prepare_dev_roots(directory: &Path) -> io::Result<()> {
    let refused = || io::Error::from(io::ErrorKind::PermissionDenied);
    let instance = directory.parent().ok_or_else(refused)?;
    let instances = instance.parent().ok_or_else(refused)?;
    if instances.canonicalize()? != instances {
        return Err(refused());
    }
    let data = instance.join("data");
    for path in [instance, directory, &data] {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !path.symlink_metadata()?.is_dir() {
                    return Err(refused());
                }
            }
            Err(error) => return Err(error),
        }
    }
    let mut pending = vec![data, directory.to_owned()];
    while let Some(dir) = pending.pop() {
        tokio::task::yield_now().await;
        for item in fs::read_dir(dir)? {
            let entry = item?;
            // DirEntry::metadata does not follow links.
            let meta = entry.metadata()?;
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                if !meta.is_file() {
                    return Err(refused());
                }
                #[cfg(unix)]
                if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                    return Err(refused());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn dev_staging_leaves_other_environments_untouched() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let instances = root.join("dev/instances");
        let other = root.join("production/instances/other/data");
        fs::create_dir_all(&instances)?;
        fs::create_dir_all(other.join("games"))?;
        let private = other.join("games/build");
        fs::write(&private, b"private")?;
        let instance = instances.join("session");
        let directory = instance.join("1");
        symlink(&other, &instance)?;
        assert!(prepare_dev_roots(&directory).await.is_err());
        assert!(!other.join("1").exists());
        fs::remove_file(&instance)?;
        fs::create_dir(&instance)?;
        let data = instance.join("data");
        symlink(&other, &data)?;
        assert!(prepare_dev_roots(&directory).await.is_err());
        fs::remove_file(&data)?;
        prepare_dev_roots(&directory).await?;
        symlink(&other, data.join("world"))?;
        assert!(prepare_dev_roots(&directory).await.is_err());
        fs::remove_file(data.join("world"))?;
        fs::hard_link(&private, directory.join("linked"))?;
        assert!(prepare_dev_roots(&directory).await.is_err());
        assert_eq!(fs::read(&private)?, b"private");
        Ok(())
    }

    #[test]
    fn local_world_changes_share_the_node_but_wait_for_a_backup()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let backup = fs::File::open(root.path())?;
        let one = world_lease(root.path())?;
        let two = world_lease(root.path())?;
        assert!(matches!(
            backup.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop((one, two));
        backup.try_lock()?;
        assert!(matches!(
            world_lease(root.path()),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(backup);
        world_lease(root.path())?;
        Ok(())
    }
}
