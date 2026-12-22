//! Fetch and verify everything one lifetime needs, in its own task. The
//! supervision loop keeps polling, reporting and sending heartbeats while a
//! transfer runs, so a slow download never costs other servers their lease.
//!
//! A transient control error is retried here until the startup limit. The
//! instance stays in `preparing` meanwhile and keeps its generation.

use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

use atoll_client::Client;
use atoll_control::{FetchArtifact, Work};
use atoll_ops::control::{NODE_ARTIFACT, NODE_MAP};
use atoll_store::{BlobError, BlobId, BlobStore};
use atoll_types::{ApiError, ErrorCode, NetworkId, NodeId};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Serialize, de::DeserializeOwned};
use tokio::task::JoinHandle;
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
        let mut pause = Duration::from_millis(500);
        loop {
            match self.client.read::<T>(name, input).await {
                Ok(receipt) => return Ok(receipt.output),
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
    pub(crate) control: Control,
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
        if let Err(error) = self.fetch(work).await {
            return Err(match error {
                Error::Control(e) if e.code == ErrorCode::NotFound || transient(&e) => {
                    Failure::Report {
                        reason: "artifact_unavailable",
                        retry: transient(&e),
                    }
                }
                Error::Control(_) => Failure::Agent(error),
                _ => Failure::fixed("artifact_corrupt"),
            });
        }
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
        let provisioned = content::provision(&self.control, self.network_id, work, &self.directory)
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
        let request = |digest| FetchArtifact {
            network_id: self.network_id,
            node_id: self.node_id,
            instance_id: work.assignment.id,
            generation: work.assignment.generation,
            digest,
        };
        for digest in work.manifest.retained_blobs() {
            let objects = artifacts::for_pin(&objects, work.manifest.runtime_digest, digest);
            match objects.verify(digest) {
                Ok(()) => continue,
                Err(BlobError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(Error::Assignment),
            }
            let encoded: String = self.control.read(NODE_ARTIFACT, &request(digest)).await?;
            let bytes = STANDARD.decode(encoded).map_err(|_| Error::Assignment)?;
            if BlobId::digest(&bytes) != digest
                || objects.put(&bytes).map_err(|_| Error::Inventory)? != digest
            {
                return Err(Error::Assignment);
            }
        }
        if let Some(digest) = work.manifest.map
            && work.manifest.distro == "arena"
        {
            let objects: Vec<String> = self.control.read(NODE_MAP, &request(digest)).await?;
            fs::create_dir_all(&self.directory)?;
            arena_map::stage(&self.directory, objects)?;
        }
        Ok(())
    }
}
