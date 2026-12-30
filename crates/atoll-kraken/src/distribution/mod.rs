//! Ordered release delivery for one network and environment.
//!
//! Construct a [Hub] from the same store as the publisher and derive a [Grant]
//! from the authenticated principal for each connection. Pass both to [drive]
//! or the optional WebSocket adapter. Revoke a live grant on permission changes.
//! The durable release log is the queue. Each connection holds a projected
//! base and at most one prepared transition, regardless of publication rate.
//! [Hub::new] bounds outstanding generations before a snapshot replaces replay.
//! Synchronous policy and reporting methods belong on a blocking worker.

mod definitions;
mod grant;
mod protocol;
pub(crate) mod rollout;
pub(crate) mod settle;
mod transport;

use std::{future::pending, sync::Arc};

use atoll_store::{BlobId, EventStream, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ErrorCode};
use futures_util::future::BoxFuture;

pub use definitions::{PinnedDefinitions, ServiceDefinition};
pub use grant::{EntryRule, Grant};
pub use protocol::*;
pub use rollout::{ConsumerStatus, FinishEffect, Recovery, ReleaseTrial, Rollout, RolloutStatus};
pub(crate) use rollout::{
    check_backup, check_rollout, check_settings, projected_release, raise_floor,
    retained_generations,
};
pub use settle::{
    Controller, DECISION_TIME, Ended, NO_CONSUMER_GRACE, PUBLICATION_TIME, SettleReason, Settled,
};
pub use transport::*;

use crate::{
    Kraken, ReleaseManifest, Result,
    release::{GENERATIONS, environment, release},
    schema::invalid,
};

/// An independent distributor for one environment. Multiple handles coordinate
/// through committed storage, including compaction and rollout decisions.
#[derive(Clone)]
pub struct Hub<S = Store> {
    cms: Kraken<S>,
    environment: String,
    capacity: u64,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(atoll_store::Error::from)?
}

impl<S: Storage> Hub<S> {
    /// Open an existing environment with a positive generation window.
    pub fn new(cms: Kraken<S>, environment: &str, capacity: usize) -> Result<Self> {
        if capacity == 0 {
            return Err(invalid("distribution capacity must be positive"));
        }
        cms.environment(environment)?;
        Ok(Self {
            cms,
            environment: environment.to_owned(),
            capacity: capacity as u64,
        })
    }

    fn manifest(&self, generation: u64) -> Result<ReleaseManifest> {
        let network = self.cms.network;
        Ok(self.cms.store.read(|tx| {
            let key = (network, self.environment.clone(), generation);
            if let Some(row) = tx.get(GENERATIONS, &key)? {
                return release(tx, network, row.value);
            }
            // Releases predating the index are still addressable by parent.
            let mut id = environment(tx, network, &self.environment)?.active;
            while let Some(current) = id {
                let item = release(tx, network, current)?;
                if item.generation == generation {
                    return Ok(item);
                }
                id = item.parent;
            }
            Err(invalid("missing release generation").into())
        })?)
    }

    fn snapshot(
        &self,
        grant: &Grant,
        hello: &Hello,
        generation: u64,
        previous: Option<&Snapshot>,
    ) -> Result<Snapshot> {
        let projection = grant.projection(self.cms.network, hello)?;
        let mut snapshot = Snapshot {
            cursor: Cursor {
                generation,
                projection,
                digest: BlobId::digest(&[]),
            },
            release: None,
            published_at: "1970-01-01T00:00:00Z"
                .parse()
                .map_err(|_| invalid("invalid epoch"))?,
            entries: Default::default(),
            artifacts: Default::default(),
            compatibility: Default::default(),
        };
        if generation != 0 {
            let manifest = self.manifest(generation)?;
            snapshot.release = Some(manifest.release);
            snapshot.published_at = self.cms.release_audit(manifest.release)?.at;
            grant.project(&self.cms, hello, &manifest, previous, &mut snapshot)?;
        }
        snapshot.seal()?;
        Ok(snapshot)
    }

    /// Synchronous download gate for a separate artifact route. Never grant
    /// access on digest alone, even for an object already present locally.
    pub fn artifact(
        &self,
        grant: &Grant,
        hello: &Hello,
        cursor: Cursor,
        digest: BlobId,
    ) -> Result<Vec<u8>> {
        if grant.environment != self.environment
            || grant.projection(self.cms.network, hello)? != cursor.projection
            || cursor.generation > self.window(grant)?.desired
        {
            return Err(grant::denied());
        }
        let snapshot = self.snapshot(grant, hello, cursor.generation, None)?;
        self.download(grant, &snapshot, cursor, digest)
    }

    fn download(
        &self,
        grant: &Grant,
        snapshot: &Snapshot,
        cursor: Cursor,
        digest: BlobId,
    ) -> Result<Vec<u8>> {
        if snapshot.cursor != cursor || !snapshot.artifact_ids().any(|id| id == digest) {
            return Err(grant::denied());
        }
        let bytes = self
            .cms
            .store
            .blobs()
            .get(digest)
            .map_err(atoll_store::Error::from)?;
        grant.check()?;
        Ok(bytes)
    }

    /// Bind a cursor to its authenticated projection and capture the starting
    /// generation. No writer lock is held during hydration or network I/O.
    pub async fn subscribe(&self, grant: Grant, hello: Hello) -> Result<Subscription<S>> {
        if grant.environment != self.environment {
            return Err(grant::denied());
        }
        let projection = grant.projection(self.cms.network, &hello)?;
        let hub = self.clone();
        blocking(move || {
            let window = hub.window(&grant)?;
            let mut reason = None;
            let mut base = None;
            if let Some(cursor) = hello.cursor {
                reason = if cursor.projection != projection {
                    Some(ResetReason::ProjectionChanged)
                } else if cursor.generation > window.desired {
                    Some(ResetReason::Gap)
                } else if cursor.generation < window.floor {
                    Some(ResetReason::Compacted)
                } else if window.desired - cursor.generation > hub.capacity {
                    Some(ResetReason::SlowConsumer)
                } else {
                    let before = hub.snapshot(&grant, &hello, cursor.generation, None)?;
                    if before.cursor != cursor {
                        Some(ResetReason::Gap)
                    } else {
                        base = Some(before);
                        None
                    }
                };
            }
            let mut next = None;
            let current = if let Some(before) = base {
                if before.cursor.generation == window.desired {
                    next = Some(ServerMessage::Current(before.cursor));
                }
                before
            } else {
                let snapshot = hub.snapshot(&grant, &hello, window.desired, None)?;
                next = Some(ServerMessage::Snapshot(snapshot.clone()));
                snapshot
            };
            let first = current.cursor.generation;
            hub.assign(&grant, window.desired, first)?;
            Ok(Subscription {
                hub,
                grant,
                hello,
                first,
                current: Arc::new(current),
                reason,
                next,
                work: None,
            })
        })
        .await
    }

    async fn advance(
        self,
        grant: Grant,
        hello: Hello,
        before: Arc<Snapshot>,
        fresh: bool,
    ) -> Result<Delivery> {
        let mut revoked = grant.revoked.subscribe();
        loop {
            let hub = self.clone();
            let auth = grant.clone();
            let window = blocking(move || hub.window(&auth)).await?;
            let base = before.cursor.generation;
            if fresh || window.desired != base {
                let reset = if fresh {
                    Some(ResetReason::Gap)
                } else if base < window.floor {
                    Some(ResetReason::Compacted)
                } else if window.desired < base || window.desired - base > self.capacity {
                    Some(ResetReason::SlowConsumer)
                } else {
                    None
                };
                let generation = if reset.is_some() {
                    window.desired
                } else {
                    base + 1
                };
                return blocking(move || {
                    let view = self.snapshot(&grant, &hello, generation, Some(&before))?;
                    let message = if reset.is_some() {
                        ServerMessage::Snapshot(view.clone())
                    } else {
                        ServerMessage::Change(view.delta(&before))
                    };
                    self.assign(&grant, window.desired, generation)?;
                    Ok(Delivery {
                        view: Arc::new(view),
                        message,
                        reset,
                    })
                })
                .await;
            }
            // The watermark and eligible head came from one read transaction.
            // A commit before registration will be replayed by subscribe_from.
            let mut events = self.cms.store.subscribe_from(window.tail);
            let timer = async {
                match window.wake {
                    Some(delay) => tokio::time::sleep(delay).await,
                    None => pending().await,
                }
            };
            tokio::select! {
                _ = revoked.changed() => return Err(grant::denied()),
                _ = timer => (),
                event = events.recv() => {
                    event?.ok_or_else(|| ApiError::new(ErrorCode::Unavailable, "release stream closed"))?;
                }
            }
        }
    }
}

struct Delivery {
    view: Arc<Snapshot>,
    message: ServerMessage,
    reset: Option<ResetReason>,
}

/// One independent subscription. Cancelling [Self::next] to serve a client
/// request retains the same work and cannot consume an unseen transition.
pub struct Subscription<S = Store> {
    hub: Hub<S>,
    grant: Grant,
    hello: Hello,
    first: u64,
    current: Arc<Snapshot>,
    reason: Option<ResetReason>,
    next: Option<ServerMessage>,
    work: Option<BoxFuture<'static, Result<Delivery>>>,
}

impl<S: Storage> Subscription<S> {
    /// Wait for a snapshot, replay, current confirmation or committed change.
    pub async fn next(&mut self) -> Result<ServerMessage> {
        self.grant.check()?;
        if let Some(reason) = self.reason.take() {
            return Ok(ServerMessage::Reset(reason));
        }
        if let Some(message) = self.next.take() {
            return Ok(message);
        }
        let job = self.work.get_or_insert_with(|| {
            Box::pin(self.hub.clone().advance(
                self.grant.clone(),
                self.hello.clone(),
                self.current.clone(),
                false,
            ))
        });
        let result = job.await;
        self.work = None;
        self.grant.check()?;
        let delivery = result?;
        self.current = delivery.view;
        if let Some(reset) = delivery.reset {
            self.first = self.current.cursor.generation;
            self.next = Some(delivery.message);
            return Ok(ServerMessage::Reset(reset));
        }
        Ok(delivery.message)
    }

    /// Process one inbound frame. Resync returns a fresh snapshot directly.
    pub async fn receive(&mut self, message: ClientMessage) -> Result<Option<ServerMessage>> {
        self.grant.check()?;
        let hub = self.hub.clone();
        let grant = self.grant.clone();
        match message {
            ClientMessage::Hello(_) => Err(invalid("duplicate Kraken hello")),
            ClientMessage::Resync => {
                self.work = None;
                let delivery = hub
                    .advance(grant, self.hello.clone(), self.current.clone(), true)
                    .await?;
                self.grant.check()?;
                self.reason = None;
                self.next = None;
                self.current = delivery.view;
                self.first = self.current.cursor.generation;
                Ok(Some(delivery.message))
            }
            ClientMessage::Ack(ack) => {
                if !(self.first..=self.current.cursor.generation).contains(&ack.generation) {
                    return Err(grant::denied());
                }
                blocking(move || hub.acknowledge(&grant, ack)).await?;
                Ok(None)
            }
            ClientMessage::Fetch { cursor, digest } => {
                let hello = self.hello.clone();
                let current = self.current.clone();
                let bytes = blocking(move || {
                    if cursor == current.cursor {
                        // Already projected with this connection's immutable grant.
                        hub.download(&grant, &current, cursor, digest)
                    } else {
                        // The next publication may have overtaken this request.
                        hub.artifact(&grant, &hello, cursor, digest)
                    }
                })
                .await?;
                Ok(Some(ServerMessage::Artifact {
                    cursor,
                    digest,
                    bytes,
                }))
            }
        }
    }
}
