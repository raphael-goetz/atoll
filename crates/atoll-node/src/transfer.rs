//! Fetch and verify everything one lifetime needs, in its own task. The
//! supervision loop keeps polling, reporting and sending heartbeats while a
//! transfer runs, so a slow download never costs other servers their lease.
//!
//! A transient control error is retried here until the startup limit. The
//! instance stays in `preparing` meanwhile and keeps its generation.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_client::Client;
use atoll_control::{FetchArtifact, Work};
use atoll_ops::control::{NODE_ARTIFACT, NODE_MAP};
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

/// A running transfer. Dropping it stops the task at its next await.
pub(crate) struct Running(JoinHandle<Result<PathBuf, Failure>>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Running {
    /// The result if it arrives within this time. A finished transfer must
    /// not be asked again.
    pub(crate) async fn result(&mut self, wait: Duration) -> Option<Result<PathBuf, Failure>> {
        match tokio::time::timeout(wait, &mut self.0).await {
            Err(_) => None,
            Ok(Ok(result)) => Some(result),
            Ok(Err(_)) => Some(Err(Failure::Agent(Error::Local(io::Error::other(
                "transfer stopped",
            ))))),
        }
    }

    /// Stop and wait until the task no longer touches the data directory.
    pub(crate) async fn cancel(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Transfer {
    pub(crate) fn spawn(self, work: Work) -> Running {
        Running(tokio::spawn(async move { self.run(&work).await }))
    }

    async fn run(&self, work: &Work) -> Result<PathBuf, Failure> {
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
                warn!(instance = %work.assignment.id, reason = error.reason(), code = ?error.code(), %error, "content release not provisioned");
                Failure::Report {
                    reason: error.reason(),
                    retry: matches!(&error, ContentError::Unavailable(e) if transient(e)),
                }
            })?;
        content::configure(&self.directory, provisioned.as_ref())
            .map_err(|_| Failure::fixed("invalid_configuration"))?;
        Ok(executable)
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
            && matches!(work.manifest.distro.as_str(), "arena" | "dev")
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn dev_staging_leaves_other_environments_untouched() -> io::Result<()> {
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
}
