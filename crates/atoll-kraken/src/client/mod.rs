//! Consumer SDK for game servers and proxies.
//!
//! Provision a cache directory, a [Hello], its trusted projection fingerprint
//! and a local [Compiler]. Send [Client::hello] on each connection. Feed
//! publisher frames to [Client::receive] and return the resulting frames in
//! order. Call [Client::disconnect] when disconnected. Keep a [View] per match
//! and use its pack offers on reconnect. An active match never reads the cache.
//!
//! Only the host knows when it reaches each activation boundary. Forward the
//! optional acknowledgement from [Client::activate] or the rejection from
//! [ActivationError]. A lost connection can safely retry the current cursor.

mod cache;
mod runtime;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_store::BlobId;
use atoll_types::{ApiError, ErrorCode, Timestamp};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub use cache::Cache;
use runtime::Runtime;
pub use runtime::{Activation, Boundary, Compiler, PackReceipt, View};

use crate::{
    Result,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Cursor, Hello, Phase, ServerMessage,
        Snapshot, VERSION,
    },
    schema::invalid,
};

// Acquire before enqueueing blocking work. A burst on many connections cannot
// exhaust Tokio's blocking pool or schedule unbounded parallel compilations.
static WORKERS: Semaphore = Semaphore::const_new(8);

async fn worker<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let permit = WORKERS.acquire().await.map_err(|_| unavailable())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f()
    })
    .await
    .map_err(atoll_store::Error::from)?
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Kraken cache worker unavailable")
}

/// Admission data for the last *fully activated* generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Readiness {
    /// Absent on a cold installation.
    pub active: Option<Cursor>,
    /// Elapsed since publication, independent of reconnect or reboot.
    pub age: Option<Duration>,
    /// Offline, recovering, rejected or outside the freshness policy.
    pub degraded: bool,
    /// A complete compatible release satisfies the requested policy.
    pub ready: bool,
}

/// An activation failure and its ready-to-send rejection. The current view is
/// unchanged. A missing pack response can be retried after successful loading.
#[derive(Debug, thiserror::Error)]
#[error("Kraken activation rejected: {reason}")]
pub struct ActivationError {
    reason: Box<ApiError>,
    consumer: String,
    generation: u64,
}

impl ActivationError {
    /// Report this failure to the publisher.
    pub fn into_message(self) -> ClientMessage {
        ClientMessage::Ack(Acknowledgement::new(
            &self.consumer,
            self.generation,
            Phase::Rejected(*self.reason),
        ))
    }
}

type ActivationResult = std::result::Result<(Activation, Option<ClientMessage>), ActivationError>;
type Artifacts = HashMap<BlobId, Arc<[u8]>>;

#[derive(Default)]
struct Download {
    artifacts: Artifacts,
    missing: Vec<BlobId>,
    bytes: u64,
}

impl Download {
    fn start(cache: &Cache, snapshot: &Snapshot) -> Result<Self> {
        let mut download = Self::default();
        let mut seen = HashSet::new();
        for digest in snapshot.artifact_ids().filter(|id| seen.insert(*id)) {
            if let Some(data) = cache.load(digest) {
                download.add(digest, data, cache.max_bytes())?;
            } else {
                download.missing.push(digest);
            }
        }
        Ok(download)
    }

    fn add(&mut self, digest: BlobId, bytes: Arc<[u8]>, limit: u64) -> Result<()> {
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        if self.bytes > limit {
            return Err(invalid("download exceeds cache byte limit"));
        }
        self.artifacts.insert(digest, bytes);
        Ok(())
    }
}

/// Single-owner synchronization state. Copy immutable [View] handles into
/// gameplay or proxy workers, keeping the synchronization loop off the tick.
pub struct Client {
    hello: Hello,
    projection: Option<BlobId>,
    cache: Arc<Mutex<Cache>>,
    limit: u64,
    compiler: Arc<Compiler>,
    runtime: Runtime,
    // A verified wire base can advance past a locally incompatible schema.
    // Reconnect only from a successfully compiled, durably installed base.
    base: Option<Arc<Snapshot>>,
    staged: Option<Arc<Snapshot>>,
    active_at: Option<Timestamp>,
    download: Option<Download>,
    online: bool,
    activation_failed: bool,
    // The publisher rejected our cursor and promised a complete snapshot,
    // which may be older than ours after it was restored from a backup.
    recovering: bool,
}

impl Client {
    /// Recover the newest verified, compatible slot, falling back through
    /// corrupt, foreign and locally unsupported manifests. A cold start is
    /// successful but unready. Provision the current fingerprint on each boot.
    pub async fn open(
        cache: Cache,
        mut hello: Hello,
        projection: BlobId,
        compiler: Arc<Compiler>,
    ) -> Result<Self> {
        if hello.kind == ConsumerKind::Studio || hello.version != VERSION {
            return Err(invalid("expected a supported runtime hello"));
        }
        hello.cursor = None;
        worker(move || {
            let mut runtime = Runtime::default();
            let mut staged = None;
            for snapshot in cache.candidates()? {
                if snapshot.cursor.projection != projection || snapshot.release.is_none() {
                    continue;
                }
                let Ok(download) = Download::start(&cache, &snapshot) else {
                    continue;
                };
                if download.missing.is_empty()
                    && let Ok(plan) =
                        compiler.prepare(&snapshot, &hello.capabilities, download.artifacts, None)
                {
                    runtime.restore(plan)?;
                    staged = Some(Arc::new(snapshot));
                    break;
                }
            }
            Ok(Self {
                hello,
                projection: Some(projection),
                limit: cache.max_bytes(),
                cache: Arc::new(Mutex::new(cache)),
                compiler,
                runtime,
                active_at: staged.as_ref().map(|s| s.published_at),
                base: staged.clone(),
                staged,
                download: None,
                online: false,
                activation_failed: false,
                recovering: false,
            })
        })
        .await
    }

    /// Build a resume request using only a locally verified cursor.
    pub fn hello(&self) -> Hello {
        Hello {
            cursor: self.staged.as_ref().map(|s| s.cursor),
            ..self.hello.clone()
        }
    }

    /// Drop any uncommitted downloads while keeping the last working view.
    pub fn disconnect(&mut self) {
        self.online = false;
        self.download = None;
        self.recovering = false;
        self.base = self.staged.clone();
    }

    /// Apply a maximum publication age for sensitive policies such as routing.
    /// Pass `None` if compatible offline releases may be used indefinitely.
    pub fn readiness(&self, now: Timestamp, max_age: Option<Duration>) -> Readiness {
        let active = self
            .runtime
            .view()
            .map(|v| v.cursor())
            .filter(|c| c.generation > 0);
        let age = self.active_at.and_then(|at| now.duration_since(at));
        let ready = active.is_some() && age.is_some_and(|age| max_age.is_none_or(|max| age <= max));
        Readiness {
            active,
            age,
            ready,
            degraded: !self.online || !ready || self.activation_failed,
        }
    }

    /// Clone the active immutable view. Hold this handle for a match's lifetime.
    pub fn view(&self) -> Option<View> {
        self.runtime.view()
    }

    /// The newest verified and compiled snapshot, with authored keys. It can be
    /// ahead of [Self::view] until the host activates it.
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.staged.as_deref()
    }

    /// Offer the pending release's packs to a session.
    pub fn offer(&self, session: Uuid) -> Option<PackReceipt> {
        self.runtime.offer(session)
    }

    /// Advance the declared host boundary. No disk, network or payload decoding.
    pub fn activate(
        &mut self,
        expected: u64,
        tick: u64,
        boundary: Boundary,
        capabilities: &BTreeSet<String>,
    ) -> ActivationResult {
        let result = self
            .runtime
            .activate(expected, tick, boundary, capabilities);
        self.activation(expected, result)
    }

    /// Apply a completed set of successful pack loads at the host tick.
    pub fn activate_packs(
        &mut self,
        expected: u64,
        tick: u64,
        receipt: &PackReceipt,
        capabilities: &BTreeSet<String>,
    ) -> ActivationResult {
        let result = self
            .runtime
            .activate_packs(expected, tick, receipt, capabilities);
        self.activation(expected, result)
    }

    fn activation(&mut self, generation: u64, result: Result<Activation>) -> ActivationResult {
        self.activation_failed = result.is_err();
        let activation = result.map_err(|reason| ActivationError {
            reason: Box::new(reason),
            generation,
            consumer: self.hello.consumer.clone(),
        })?;
        let ack = activation.complete.then(|| {
            self.active_at = self.staged.as_ref().map(|s| s.published_at);
            self.ack(generation, Phase::Activated)
        });
        Ok((activation, ack))
    }

    fn ack(&self, generation: u64, phase: Phase) -> ClientMessage {
        ClientMessage::Ack(Acknowledgement::new(
            &self.hello.consumer,
            generation,
            phase,
        ))
    }

    fn reset(&mut self) {
        self.online = false;
        self.download = None;
        self.base = None;
    }

    /// Drop the view and both disk slots, so that no restart brings them back.
    async fn forget(&mut self) -> Result<()> {
        self.runtime = Runtime::default();
        self.active_at = None;
        self.staged = None;
        let cache = self.cache.clone();
        worker(move || cache.lock().map_err(|_| unavailable())?.invalidate()).await
    }

    /// Validate one delivery from the authenticated publisher, request missing
    /// bytes one at a time and stage a complete compatible snapshot. A gap
    /// requests resync. A publisher reset already promises a fresh snapshot.
    /// A projection reset discards the old grant and both disk slots, and so
    /// does a publisher that was restored to before its first publication. The
    /// host must also retire any externally held views of that content.
    pub async fn receive(&mut self, message: ServerMessage) -> Result<Vec<ClientMessage>> {
        let cursor = match &message {
            ServerMessage::Reset(reason) => {
                self.reset();
                self.recovering = true;
                if *reason == crate::distribution::ResetReason::ProjectionChanged {
                    self.projection = None;
                    self.forget().await?;
                }
                return Ok(Vec::new());
            }
            ServerMessage::Current(cursor) => {
                if self.hello().cursor != Some(*cursor) {
                    self.reset();
                    return Ok(vec![ClientMessage::Resync]);
                }
                self.online = true;
                self.recovering = false;
                let mut replies = vec![self.ack(cursor.generation, Phase::Staged)];
                if self.view().is_some_and(|v| v.cursor() == *cursor) {
                    replies.push(self.ack(cursor.generation, Phase::Activated));
                }
                return Ok(replies);
            }
            ServerMessage::Artifact { cursor, .. } => *cursor,
            ServerMessage::Snapshot(s) => s.cursor,
            ServerMessage::Change(d) => d.cursor,
        };
        if self.projection.is_some_and(|p| cursor.projection != p)
            || (self.projection.is_none() && !matches!(message, ServerMessage::Snapshot(_)))
        {
            self.disconnect();
            return Err(invalid("unprovisioned Kraken projection"));
        }
        let mut replies = Vec::new();
        if let Err(failure) = self.accept(message, cursor, &mut replies).await {
            self.online = false;
            self.download = None;
            replies.push(self.ack(cursor.generation, Phase::Rejected(failure)));
        }
        Ok(replies)
    }

    async fn accept(
        &mut self,
        message: ServerMessage,
        cursor: Cursor,
        replies: &mut Vec<ClientMessage>,
    ) -> Result<()> {
        match message {
            ServerMessage::Artifact { digest, bytes, .. } => {
                let Some(download) = self.download.as_mut() else {
                    return Ok(());
                };
                if self.base.as_ref().map(|s| s.cursor) != Some(cursor)
                    || download.missing.last() != Some(&digest)
                {
                    return Ok(());
                }
                let bytes = worker(move || {
                    if BlobId::digest(&bytes) != digest {
                        return Err(invalid("artifact digest mismatch"));
                    }
                    Ok(Arc::from(bytes))
                })
                .await?;
                download.add(digest, bytes, self.limit)?;
                download.missing.pop();
            }
            ServerMessage::Snapshot(snapshot) => {
                if self.staged.as_ref().is_some_and(|s| s.cursor == cursor) {
                    // A replayed snapshot must not invalidate pack receipts or
                    // roll back a newer in-flight download.
                    if self.base.is_none() {
                        self.base = self.staged.clone();
                    }
                    self.online = true;
                    self.recovering = false;
                    replies.push(self.ack(cursor.generation, Phase::Staged));
                    if self.view().is_some_and(|v| v.cursor() == cursor) {
                        replies.push(self.ack(cursor.generation, Phase::Activated));
                    }
                    return Ok(());
                }
                // The verified wire base can be ahead of the staged snapshot
                // while artifacts download. Only a reset permits going back.
                if !self.recovering
                    && self
                        .staged
                        .iter()
                        .chain(&self.base)
                        .any(|s| s.cursor.generation > cursor.generation)
                {
                    return Ok(());
                }
                let snapshot = worker(move || {
                    snapshot.verify()?;
                    Ok(snapshot)
                })
                .await?;
                self.projection = Some(snapshot.cursor.projection);
                if self.recovering && snapshot.release.is_none() {
                    self.forget().await?;
                }
                self.begin(snapshot).await?;
                self.recovering = false;
            }
            ServerMessage::Change(change) => {
                let Some(base) = self.base.clone() else {
                    self.reset();
                    replies.push(ClientMessage::Resync);
                    return Ok(());
                };
                if change.cursor.generation <= base.cursor.generation {
                    return Ok(());
                }
                if change.base != base.cursor
                    || change.base.generation.checked_add(1) != Some(cursor.generation)
                {
                    self.reset();
                    replies.push(ClientMessage::Resync);
                    return Ok(());
                }
                let snapshot = worker(move || change.apply(&base)).await?;
                self.begin(snapshot).await?;
            }
            _ => return Err(invalid("unexpected delivery")),
        }
        let Some(download) = self.download.as_ref() else {
            return Ok(());
        };
        if let Some(&digest) = download.missing.last() {
            replies.push(ClientMessage::Fetch { cursor, digest });
        } else {
            replies.push(self.ack(cursor.generation, Phase::Downloaded));
            self.stage().await?;
            replies.push(self.ack(cursor.generation, Phase::Staged));
        }
        Ok(())
    }

    async fn begin(&mut self, snapshot: Snapshot) -> Result<()> {
        self.download = None;
        let snapshot = Arc::new(snapshot);
        self.base = Some(snapshot.clone());
        // Generation zero is a valid wire base, never a safe boot release.
        if snapshot.release.is_none() {
            return Ok(());
        }
        let cache = self.cache.clone();
        let download = worker(move || {
            let cache = cache.lock().map_err(|_| unavailable())?;
            Download::start(&cache, &snapshot)
        })
        .await?;
        self.download = Some(download);
        Ok(())
    }

    async fn stage(&mut self) -> Result<()> {
        let snapshot = self.base.clone().ok_or_else(unavailable)?;
        let download = self.download.take().ok_or_else(unavailable)?;
        let compiler = self.compiler.clone();
        let previous = self.hello().cursor;
        let view = self.runtime.view();
        let cache = self.cache.clone();
        let capabilities = self.hello.capabilities.clone();
        let candidate = snapshot.clone();
        let plan = worker(move || {
            let plan = compiler.prepare(
                &candidate,
                &capabilities,
                download.artifacts.clone(),
                view.as_ref(),
            )?;
            cache.lock().map_err(|_| unavailable())?.install(
                &candidate,
                &download.artifacts,
                previous,
            )?;
            Ok(plan)
        })
        .await?;
        self.runtime.stage(plan)?;
        self.staged = Some(snapshot);
        self.online = true;
        Ok(())
    }
}
