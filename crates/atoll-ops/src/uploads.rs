//! Bounded file uploads shared by the HTTP upload route and the chunked
//! operations. Bytes stay in a separate blob namespace until an asset
//! registration or a world import consumes them. Unconsumed uploads expire,
//! and a sweep collects their bytes without touching any other object.
//!
//! Who may upload follows the existing grants: `content.write` for assets and
//! `maps.write` for worlds, and `parts.manage` for part folders.
//! Every record is bound to the caller's scope.

use std::{
    collections::{HashMap, HashSet},
    io::Read,
    sync::{Arc, Mutex, OnceLock, PoisonError, RwLock},
    time::Duration,
};

use atoll_store::{
    BlobError, BlobId, BlobStore, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_world::{MapStore, SkipReason, UploadId, WorldError};
use base64::{Engine, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, Principal, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, assets::Finding,
};

pub(crate) mod parts;
pub mod privacy;
#[cfg(test)]
mod tests;

atoll_types::define_id!(FileUploadId, "fup");

/// Budgets shared by the upload route and the chunked operations.
#[derive(Clone, Copy, Debug)]
pub struct UploadLimits {
    /// Largest asset file in bytes. Matches the asset pipeline's own limit.
    pub asset_bytes: u64,
    /// Largest world ZIP in bytes. Matches the archive expansion limit.
    pub world_bytes: u64,
    /// Asset bytes per scope: the library plus pending asset uploads.
    pub asset_quota: u64,
    /// Pending world upload bytes per scope.
    pub world_quota: u64,
    /// Uploads one session may stream or keep open at once.
    pub per_session: usize,
    /// Unconsumed uploads per scope.
    pub pending_per_scope: usize,
    /// How long an unconsumed upload stays pinned.
    pub ttl: Duration,
    /// Minimum age before the sweep removes an unreferenced upload object.
    pub grace: Duration,
    /// Largest decoded chunk accepted by `upload.append`. Its base64 form
    /// must fit the API's JSON body limit.
    pub chunk_bytes: usize,
    /// Largest raw part accepted by the part route.
    pub part_bytes: u64,
    /// Most parts in one chunked upload.
    pub max_parts: usize,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            asset_bytes: 32 * 1024 * 1024,
            world_bytes: 1 << 30,
            asset_quota: 512 * 1024 * 1024,
            world_quota: 2 << 30,
            per_session: 2,
            pending_per_scope: 32,
            ttl: Duration::from_secs(3600),
            grace: Duration::from_secs(600),
            chunk_bytes: 96 * 1024,
            part_bytes: 4 * 1024 * 1024,
            max_parts: 4096,
        }
    }
}

/// What the bytes will become.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UploadKind {
    /// A bounded part folder staged for installation or update.
    Part,
    /// A texture, model, Blockbench project, sound or font for the asset library.
    Asset,
    /// A ZIP of one Java world, staged for `map.import`.
    World,
}

impl UploadKind {
    /// Grant that allows this kind of upload.
    pub fn capability(self) -> &'static str {
        match self {
            Self::Part => "parts.manage",
            Self::Asset => "content.write",
            Self::World => "maps.write",
        }
    }

    fn limit(self, limits: &UploadLimits) -> u64 {
        match self {
            Self::Part => atoll_part::BUNDLE_LIMIT,
            Self::Asset => limits.asset_bytes,
            Self::World => limits.world_bytes,
        }
    }

    fn quota(self, limits: &UploadLimits) -> u64 {
        match self {
            Self::Part => limits.asset_quota,
            Self::Asset => limits.asset_quota,
            Self::World => limits.world_quota,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Part {
    blob: BlobId,
    len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Done {
    blob: BlobId,
    size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pending {
    // Only the trusted fetcher may attest the origin of a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<atoll_part::Git>,
    scope: String,
    kind: UploadKind,
    name: Option<String>,
    owner: String,
    session: String,
    created: Timestamp,
    expires: Timestamp,
    declared: u64,
    parts: Vec<Part>,
    received: u64,
    done: Option<Done>,
}

impl Pending {
    fn check_part_limit(&self, limit: usize) -> Result<(), ApiError> {
        if self.parts.len() >= limit {
            return Err(invalid(format!(
                "An upload may have at most {limit} parts. Restart with larger parts."
            )));
        }
        Ok(())
    }

    fn bytes(&self) -> u64 {
        self.done.as_ref().map_or(self.received, |d| d.size)
    }

    fn reserved(&self) -> u64 {
        // An open chunked upload reserves its declared size.
        if self.done.is_some() {
            self.bytes()
        } else {
            self.declared.max(self.received)
        }
    }
}

const FILES: Table<FileUploadId, Pending> = Table::new("uploads.files", 1);

/// A staged world that `map.import` has not consumed yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct StagedWorld {
    scope: String,
    expires: Timestamp,
}

const STAGED: Table<UploadId, StagedWorld> = Table::new("uploads.staged_worlds", 1);

/// How long a staged world waits for `map.import` before its pin is dropped.
/// Long enough for a large import job to verify every batch.
const STAGED_TTL: Duration = Duration::from_secs(24 * 3600);

/// Joining, checking and staging a world of the largest size takes longer than
/// an ordinary request. Stays below the lifetime of the change's plan.
const FINISH_BUDGET: Duration = Duration::from_secs(240);

/// Longest an upload may stay open, however often parts arrive.
const OPEN_TTL: Duration = Duration::from_secs(24 * 3600);

/// Result of a completed upload.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct UploadReceipt {
    /// Handle to pass to `asset.register`. Absent once a world was staged.
    pub upload: Option<FileUploadId>,
    /// What the bytes are for.
    pub kind: UploadKind,
    /// Exact number of bytes stored.
    pub size: u64,
    /// BLAKE3 digest of the bytes, 64 lowercase hex digits.
    pub digest: String,
    /// When an unconsumed upload is removed.
    pub expires_at: Option<Timestamp>,
    /// For a world: the staged map upload to pass to `map.import`.
    pub map_upload: Option<UploadId>,
    /// For a world: parts of the archive that were left out, such as Atoll
    /// workspace state and operating-system files (at most 64). They do not
    /// block the import.
    #[serde(default)]
    pub findings: Vec<Finding>,
}

/// Progress of an open chunked upload.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct UploadState {
    /// Handle of this upload.
    pub upload: FileUploadId,
    /// What the bytes are for.
    pub kind: UploadKind,
    /// Optional original file name, for display only.
    pub name: Option<String>,
    /// Declared total size.
    pub size: u64,
    /// Bytes received so far.
    pub received: u64,
    /// Largest chunk `upload.append` accepts, in decoded bytes.
    pub chunk_bytes: usize,
    /// Whether the upload was finished.
    pub finished: bool,
    /// BLAKE3 digest once finished.
    pub digest: Option<String>,
    /// When the upload is removed unless something consumes it.
    pub expires_at: Timestamp,
}

#[derive(Default)]
struct Tracker {
    active: HashMap<String, usize>,
    reserved: HashMap<(String, UploadKind), u64>,
    streams: usize,
    generation: u64,
}

/// Shared upload policy and in-flight accounting. Install one per host with
/// [`crate::Context::with_service`]; operations fall back to a process default.
#[derive(Clone)]
pub struct Uploads(Arc<Inner>);

struct Inner {
    limits: RwLock<UploadLimits>,
    tracker: Mutex<Tracker>,
}

impl Default for Uploads {
    fn default() -> Self {
        Self::new(UploadLimits::default())
    }
}

/// Releases a session slot and a quota reservation when dropped.
struct Slot {
    uploads: Uploads,
    session: String,
    reservation: Option<((String, UploadKind), u64)>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut tracker) = self.uploads.0.tracker.lock() {
            if let Some(count) = tracker.active.get_mut(&self.session) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    tracker.active.remove(&self.session);
                }
            }
            tracker.streams = tracker.streams.saturating_sub(1);
            if let Some((key, bytes)) = self.reservation.take()
                && let Some(total) = tracker.reserved.get_mut(&key)
            {
                *total = total.saturating_sub(bytes);
            }
        }
    }
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn too_large(limit: u64) -> ApiError {
    let mut error = invalid(format!(
        "The file is larger than the {} limit for this kind of upload",
        human(limit)
    ));
    error.details = json!({ "limit_bytes": limit });
    error
}

fn quota_used(quota: u64) -> ApiError {
    let mut error = ApiError::new(
        ErrorCode::Conflict,
        format!(
            "The upload quota of {} for this network is used up. Register or remove pending uploads, or delete unused assets.",
            human(quota)
        ),
    );
    error.details = json!({ "quota_bytes": quota });
    error
}

fn busy(limit: usize) -> ApiError {
    let mut error = ApiError::new(
        ErrorCode::RateLimited,
        format!("At most {limit} uploads can run at once per session. Wait for one to finish."),
    );
    error.retryable = true;
    error
}

fn not_found() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        "Upload not found. It may have expired or been used already.",
    )
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Upload storage failed")
}

pub(crate) fn human(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn session_key(principal: &Principal) -> String {
    principal
        .credential()
        .map_or_else(|| principal.id.clone(), |c| c.to_string())
}

fn check_name(name: &Option<String>) -> Result<(), ApiError> {
    if let Some(name) = name
        && (name.is_empty()
            || name.len() > 255
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control))
    {
        return Err(invalid(
            "Use a plain file name of 1 to 255 bytes without folders",
        ));
    }
    Ok(())
}

/// Check grant and scope for an upload of this kind.
pub fn authorize(principal: &Principal, kind: UploadKind) -> Result<(), ApiError> {
    if !principal.allows(kind.capability()) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Operation not permitted",
        ));
    }
    if matches!(kind, UploadKind::Asset | UploadKind::Part)
        && !principal.scope.starts_with("network:")
    {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Select a network before uploading files",
        )
        .with_guidance(crate::context::NETWORK_ADVICE));
    }
    Ok(())
}

impl Uploads {
    /// Use these budgets for every upload on this host.
    pub fn new(limits: UploadLimits) -> Self {
        Self(Arc::new(Inner {
            limits: RwLock::new(limits),
            tracker: Mutex::default(),
        }))
    }

    /// Effective budgets.
    pub fn limits(&self) -> UploadLimits {
        *self.0.limits.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replace the budgets of this host. Uploads already admitted keep the
    /// expiry they were given.
    pub fn configure(&self, limits: UploadLimits) {
        *self
            .0
            .limits
            .write()
            .unwrap_or_else(PoisonError::into_inner) = limits;
    }

    pub(crate) fn from_context(ctx: &Context) -> Self {
        static FALLBACK: OnceLock<Uploads> = OnceLock::new();
        ctx.service::<Uploads>()
            .cloned()
            .unwrap_or_else(|_| FALLBACK.get_or_init(Uploads::default).clone())
    }

    fn enter(&self, session: &str) -> Result<Slot, ApiError> {
        let mut tracker = self.0.tracker.lock().map_err(|_| unavailable())?;
        let count = tracker.active.entry(session.to_owned()).or_default();
        if *count >= self.limits().per_session {
            return Err(busy(self.limits().per_session));
        }
        *count += 1;
        tracker.streams += 1;
        tracker.generation = tracker.generation.wrapping_add(1);
        Ok(Slot {
            uploads: self.clone(),
            session: session.to_owned(),
            reservation: None,
        })
    }

    /// Reserve up to the kind limit within the remaining scope quota and
    /// return the number of bytes this upload may write.
    fn reserve(
        &self,
        slot: &mut Slot,
        store: &Store,
        scope: &str,
        kind: UploadKind,
        wanted: Option<u64>,
    ) -> Result<u64, ApiError> {
        let limits = &self.limits();
        let limit = kind.limit(limits);
        if wanted.is_some_and(|w| w > limit) {
            return Err(too_large(limit));
        }
        let used = store.read(|tx| used(tx, scope, kind))?;
        let mut tracker = self.0.tracker.lock().map_err(|_| unavailable())?;
        let key = (scope.to_owned(), kind);
        let reserved = tracker.reserved.get(&key).copied().unwrap_or_default();
        let quota = kind.quota(limits);
        let left = quota.saturating_sub(used).saturating_sub(reserved);
        let grant = wanted.unwrap_or(limit).min(limit);
        if left == 0 || wanted.is_some_and(|w| w > left) {
            return Err(quota_used(quota));
        }
        let grant = grant.min(left);
        *tracker.reserved.entry(key.clone()).or_default() += grant;
        slot.reservation = Some((key, grant));
        Ok(grant)
    }

    fn idle_generation(&self) -> Option<u64> {
        let tracker = self.0.tracker.lock().ok()?;
        (tracker.streams == 0).then_some(tracker.generation)
    }

    /// Remove expired uploads and collect upload bytes nothing pins. Skips
    /// collection while any upload is in flight. Returns removed records.
    pub fn sweep(&self, store: &Store) -> Result<usize, ApiError> {
        self.sweep_inner(store, false)
    }

    fn sweep_inner(&self, store: &Store, background: bool) -> Result<usize, ApiError> {
        let now = Timestamp::now();
        let idle = self.idle_generation();
        let (removed, live) = store.write(|tx| {
            let mut expired = Vec::new();
            let mut live = HashSet::new();
            tx.visit(FILES, |id, row| {
                if row.value.expires <= now {
                    expired.push(id);
                } else {
                    live.extend(row.value.parts.iter().map(|p| p.blob));
                    live.extend(row.value.done.as_ref().map(|d| d.blob));
                }
                Ok(())
            })?;
            for id in &expired {
                tx.delete(FILES, id, None)?;
            }
            let mut worlds = Vec::new();
            tx.visit(STAGED, |id, row| {
                if row.value.expires <= now {
                    worlds.push((id, row.value.scope));
                }
                Ok(())
            })?;
            Ok((expired.len(), (live, worlds)))
        })?;
        let (live, worlds) = live;
        // A failed discard must leave its deadline for the next sweep.
        // Other worlds and unrelated uploads can still be collected.
        let mut failure = None;
        for (id, scope) in worlds {
            if let Err(error) = store.write(|tx| {
                MapStore::expire_upload(tx, &scope, id)?;
                tx.delete(STAGED, &id, None)?;
                Ok(())
            }) {
                failure = Some(error);
            }
        }
        // Even a stream that finished since the snapshot invalidates its
        // roots. Keep admission closed while collecting from a valid snapshot.
        if let Some(start) = idle
            && let Ok(tracker) = self.0.tracker.lock()
            && tracker.generation == start
        {
            let collected = store
                .blobs()
                .uploads()
                .and_then(|blobs| blobs.gc(&live, self.limits().grace));
            if collected.is_err() {
                if !background {
                    return Err(unavailable());
                }
                tracing::warn!("Upload file cleanup failed and will retry on the next sweep");
            }
        }
        if let Some(error) = failure {
            if !background {
                return Err(error.into());
            }
            tracing::warn!("Staged world cleanup will retry on the next sweep");
        }
        Ok(removed)
    }

    /// Stream one complete file into the upload namespace with bounded
    /// memory. Run on a blocking worker. A read error, such as a body that
    /// stops halfway, discards the staged bytes and records nothing.
    pub fn receive(
        &self,
        store: &Store,
        principal: &Principal,
        kind: UploadKind,
        name: Option<String>,
        body: impl Read,
    ) -> Result<UploadReceipt, ApiError> {
        authorize(principal, kind)?;
        check_name(&name)?;
        let _ = self.sweep(store);
        let session = session_key(principal);
        let mut slot = self.enter(&session)?;
        let scope = principal.scope.clone();
        check_pending_count(store, &scope, &self.limits())?;
        let grant = self.reserve(&mut slot, store, &scope, kind, None)?;
        let blobs = upload_blobs(store)?.with_max_bytes(grant);
        let mut body = Counting {
            inner: body,
            count: 0,
        };
        let blob = blobs.put_reader(&mut body).map_err(|error| match error {
            BlobError::TooLarge { .. } if grant < kind.limit(&self.limits()) => {
                quota_used(kind.quota(&self.limits()))
            }
            BlobError::TooLarge { .. } => too_large(kind.limit(&self.limits())),
            BlobError::Io(_) => invalid("The upload stopped before the file was complete"),
            _ => unavailable(),
        })?;
        let size = body.count;
        if size == 0 {
            return Err(invalid("The file is empty"));
        }
        let now = Timestamp::now();
        let expires = now.checked_add(self.limits().ttl).ok_or_else(unavailable)?;
        let pending = Pending {
            git: None,
            scope: scope.clone(),
            kind,
            name,
            owner: principal.id.clone(),
            session,
            created: now,
            expires,
            declared: size,
            parts: Vec::new(),
            received: size,
            done: Some(Done { blob, size }),
        };
        let id = FileUploadId::generate();
        store.write(|tx| {
            // The body can outlive its credential. Do not recreate an
            // erased account's staging row after the erasure committed.
            principal.authorize(kind.capability(), Some(tx))?;
            tx.put(FILES, &id, &pending, Some(0))?;
            Ok(())
        })?;
        drop(slot);
        self.complete(store, principal, id, pending)
    }

    /// After the bytes are complete: stage a world, or keep an asset pinned.
    fn complete(
        &self,
        store: &Store,
        principal: &Principal,
        id: FileUploadId,
        pending: Pending,
    ) -> Result<UploadReceipt, ApiError> {
        let done = pending.done.clone().ok_or_else(unavailable)?;
        if pending.kind == UploadKind::World {
            let staged = stage_world(store, principal, done.blob);
            // The ZIP itself is never needed again, whatever the outcome.
            store.write(|tx| {
                tx.delete(FILES, &id, None)?;
                Ok(())
            })?;
            let _ = self.sweep(store);
            let (map_upload, findings) = staged?;
            return Ok(UploadReceipt {
                upload: None,
                kind: UploadKind::World,
                size: done.size,
                digest: done.blob.to_string(),
                expires_at: None,
                map_upload: Some(map_upload),
                findings,
            });
        }
        Ok(UploadReceipt {
            upload: Some(id),
            kind: pending.kind,
            size: done.size,
            digest: done.blob.to_string(),
            expires_at: Some(pending.expires),
            map_upload: None,
            findings: Vec::new(),
        })
    }

    /// Append one raw part to an open chunked upload at an exact offset.
    pub fn receive_part(
        &self,
        store: &Store,
        principal: &Principal,
        upload: FileUploadId,
        offset: u64,
        body: impl Read,
    ) -> Result<UploadState, ApiError> {
        let row = open_record(store, principal, upload)?;
        authorize(principal, row.kind)?;
        let slot = self.enter(&session_key(principal))?;
        let remaining = row.declared.saturating_sub(row.received);
        let limit = self.limits().part_bytes.min(remaining);
        if offset != row.received {
            return Err(invalid(format!("Send the part at offset {}", row.received)));
        }
        let blobs = upload_blobs(store)?.with_max_bytes(limit);
        let mut body = Counting {
            inner: body,
            count: 0,
        };
        let blob = blobs.put_reader(&mut body).map_err(|error| match error {
            BlobError::TooLarge { .. } => invalid(format!(
                "A part may hold at most {} and must not exceed the declared size",
                human(self.limits().part_bytes)
            )),
            BlobError::Io(_) => invalid("The part stopped before it was complete"),
            _ => unavailable(),
        })?;
        let len = body.count;
        let state = store.write(|tx| {
            principal.authorize(row.kind.capability(), Some(tx))?;
            Ok(append(tx, principal, upload, offset, blob, len, self)?)
        })?;
        drop(slot);
        Ok(state)
    }
}

/// Counts bytes as they stream into the blob store.
struct Counting<R> {
    inner: R,
    count: u64,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count += n as u64;
        Ok(n)
    }
}

fn upload_blobs(store: &Store) -> Result<BlobStore, ApiError> {
    store.blobs().uploads().map_err(|_| unavailable())
}

fn used(tx: &impl ReadTransaction, scope: &str, kind: UploadKind) -> atoll_store::Result<u64> {
    let mut total = 0u64;
    tx.visit(FILES, |_, row| {
        if row.value.scope == scope && row.value.kind == kind {
            total = total.saturating_add(row.value.reserved());
        }
        Ok(())
    })?;
    if kind == UploadKind::Asset {
        total = total.saturating_add(crate::assets::library_bytes(tx, scope)?);
    }
    Ok(total)
}

fn check_pending_count(store: &Store, scope: &str, limits: &UploadLimits) -> Result<(), ApiError> {
    let count = store.read(|tx| {
        let mut count = 0;
        tx.visit(FILES, |_, row| {
            count += usize::from(row.value.scope == scope);
            Ok(())
        })?;
        Ok(count)
    })?;
    if count >= limits.pending_per_scope {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "This network already has {} unused uploads. Register them or wait until they expire.",
                limits.pending_per_scope
            ),
        ));
    }
    Ok(())
}

fn record(
    tx: &impl ReadTransaction,
    principal: &Principal,
    upload: FileUploadId,
) -> Result<atoll_store::Record<Pending>, ApiError> {
    let row = tx.get(FILES, &upload)?.ok_or_else(not_found)?;
    // Another scope's handle is indistinguishable from a missing one.
    if row.value.scope != principal.scope || row.value.expires <= Timestamp::now() {
        return Err(not_found());
    }
    Ok(row)
}

fn open_record(
    store: &Store,
    principal: &Principal,
    upload: FileUploadId,
) -> Result<Pending, ApiError> {
    let row = store.read(|tx| Ok(record(tx, principal, upload)?))?.value;
    if row.done.is_some() {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This upload is already finished",
        ));
    }
    if row.session != session_key(principal) {
        return Err(not_found());
    }
    Ok(row)
}

fn append(
    tx: &mut WriteTx,
    principal: &Principal,
    upload: FileUploadId,
    offset: u64,
    blob: BlobId,
    len: u64,
    uploads: &Uploads,
) -> Result<UploadState, ApiError> {
    let row = record(tx, principal, upload)?;
    let mut pending = row.value;
    if pending.done.is_some() || pending.session != session_key(principal) {
        return Err(not_found());
    }
    if offset != pending.received {
        return Err(invalid(format!(
            "Send the chunk at offset {}",
            pending.received
        )));
    }
    pending.check_part_limit(uploads.limits().max_parts)?;
    let received = pending.received.saturating_add(len);
    if received > pending.declared {
        return Err(invalid("The chunk goes past the declared size"));
    }
    if len == 0 {
        return Err(invalid("The chunk is empty"));
    }
    pending.parts.push(Part { blob, len });
    pending.received = received;
    // A slow link keeps its upload while parts arrive, up to a day.
    let limit = pending.created.checked_add(OPEN_TTL);
    let next = Timestamp::now().checked_add(uploads.limits().ttl);
    if let (Some(limit), Some(next)) = (limit, next) {
        pending.expires = pending.expires.max(next.min(limit));
    }
    tx.put(FILES, &upload, &pending, Some(row.version))?;
    Ok(state(upload, &pending, uploads))
}

fn state(upload: FileUploadId, pending: &Pending, uploads: &Uploads) -> UploadState {
    UploadState {
        upload,
        kind: pending.kind,
        name: pending.name.clone(),
        size: pending.declared,
        received: pending.received,
        chunk_bytes: uploads.limits().chunk_bytes,
        finished: pending.done.is_some(),
        digest: pending.done.as_ref().map(|d| d.blob.to_string()),
        expires_at: pending.expires,
    }
}

/// Say which entry of the uploader's own archive was refused, and why.
fn world_refused(error: WorldError) -> ApiError {
    let (path, reason) = match &error {
        WorldError::Invalid { path, reason } => (path.clone(), (*reason).to_owned()),
        WorldError::Nbt { path, source } => (path.clone(), source.to_string()),
        WorldError::Zip(_) => ("upload".to_owned(), "damaged ZIP archive".to_owned()),
        _ => return crate::maps::diagnostic(error),
    };
    let mut refused = invalid(if path == "upload" {
        format!("The world ZIP was refused: {reason}")
    } else {
        format!("The world ZIP was refused at {path}: {reason}")
    });
    refused.details = json!({ "path": path, "reason": reason });
    refused
}

fn stage_world(
    store: &Store,
    principal: &Principal,
    blob: BlobId,
) -> Result<(UploadId, Vec<Finding>), ApiError> {
    let scope = principal.scope.as_str();
    let file = upload_blobs(store)?
        .open_verified(blob)
        .map_err(|_| unavailable())?;
    let maps = MapStore::new(store.clone());
    // Files of a failed save arrive as an upload like any other, and nothing
    // in them proves where they come from. Whoever confirms what happens to
    // such a session may import them with the higher limit of a save.
    let prepared = if principal.allows("ops.production") {
        maps.stage_recovery(file)
    } else {
        maps.stage_zip(file)
    }
    .map_err(world_refused)?;
    let findings = prepared
        .skipped()
        .iter()
        .map(|skipped| Finding {
            code: match skipped.reason {
                SkipReason::Workspace => "skipped_workspace_data",
                SkipReason::System => "skipped_system_file",
                SkipReason::EmptyRegion => "skipped_empty_region",
                SkipReason::ItemIdentity => "removed_item_identity",
            }
            .into(),
            path: skipped.path.clone(),
        })
        .collect();
    let expires = Timestamp::now()
        .checked_add(STAGED_TTL)
        .ok_or_else(unavailable)?;
    let staged = StagedWorld {
        scope: scope.to_owned(),
        expires,
    };
    let id = maps.stage_upload_with(scope, &prepared, |tx, id| {
        tx.put(STAGED, &id, &staged, Some(0))?;
        Ok(())
    })?;
    Ok((id, findings))
}

/// Bytes of a finished asset upload for validation. Never more than the limit.
pub(crate) fn asset_bytes(
    store: &Store,
    principal: &Principal,
    upload: FileUploadId,
) -> Result<(Vec<u8>, Option<String>), ApiError> {
    let pending = store.read(|tx| Ok(record(tx, principal, upload)?))?.value;
    let done = match (&pending.done, pending.kind) {
        (Some(done), UploadKind::Asset) => done,
        (None, _) => {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Finish the upload before registering it",
            ));
        }
        _ => return Err(invalid("This upload is not an asset upload")),
    };
    let bytes = upload_blobs(store)?
        .get(done.blob)
        .map_err(|_| unavailable())?;
    Ok((bytes, pending.name))
}

/// Observed state of an upload for a plan digest.
pub(crate) fn observe(
    tx: &impl ReadTransaction,
    principal: &Principal,
    upload: FileUploadId,
) -> Result<u64, ApiError> {
    Ok(record(tx, principal, upload)?.version)
}

/// Remove a consumed upload in the registering transaction.
pub(crate) fn consume(
    tx: &mut WriteTx,
    principal: &Principal,
    upload: FileUploadId,
) -> Result<(), ApiError> {
    let row = record(tx, principal, upload)?;
    tx.delete(FILES, &upload, Some(row.version))?;
    Ok(())
}

fn store(ctx: &Context) -> Result<Store, ApiError> {
    Ok(ctx.service::<WriteServices>()?.store.clone())
}

// ----------------------------------------------------------------------------
// Operations

/// Open a chunked upload.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BeginInput {
    /// `asset` for the asset library, `world` for a world ZIP, `part` for a part folder.
    kind: UploadKind,
    /// Exact total size in bytes.
    size: u64,
    /// Original file name, for display only.
    #[serde(default)]
    name: Option<String>,
}

/// Append one chunk.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AppendInput {
    /// Handle returned by `upload.begin`.
    upload: FileUploadId,
    /// Byte offset of this chunk; must equal the bytes received so far.
    offset: u64,
    /// Chunk bytes in standard base64, at most `chunk_bytes` once decoded.
    data_base64: String,
}

/// Refer to one upload.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HandleInput {
    /// Handle returned by `upload.begin` or the upload route.
    upload: FileUploadId,
}

struct Begin;
struct Append;
struct Finish;
struct Abort;
struct Get;

impl Operation for Begin {
    type Input = BeginInput;
    type Output = UploadState;
    const NAME: &'static str = "upload.begin";
    const SUMMARY: &'static str = "Open a chunked upload for an asset, world or part";
    const DESCRIPTION: &'static str = "Declare the exact size, then send chunks with upload.append and complete with upload.finish. Assets need content.write, worlds need maps.write and part folders need parts.manage. Select a network for assets and parts. By default an upload expires after an hour of inactivity or 24 hours after opening, whichever comes first.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Operation for Append {
    type Input = AppendInput;
    type Output = UploadState;
    const NAME: &'static str = "upload.append";
    const SUMMARY: &'static str = "Append one base64 chunk to an open upload";
    const DESCRIPTION: &'static str = "Send chunks in order. The offset must equal the bytes received so far, and each chunk holds at most chunk_bytes decoded bytes.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Operation for Finish {
    type Input = HandleInput;
    type Output = UploadReceipt;
    const NAME: &'static str = "upload.finish";
    const SUMMARY: &'static str = "Complete a chunked upload and return its digest";
    const DESCRIPTION: &'static str = "Use an asset upload with asset.register and a part folder with part.install or part.update. For a world ZIP, pass the returned map_upload to map.import.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Operation for Abort {
    type Input = HandleInput;
    type Output = Value;
    const NAME: &'static str = "upload.abort";
    const SUMMARY: &'static str = "Discard an unused upload";
    const DESCRIPTION: &'static str = "Removes the upload and lets its bytes be collected.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Operation for Get {
    type Input = HandleInput;
    type Output = UploadState;
    const NAME: &'static str = "upload.get";
    const SUMMARY: &'static str = "Read the progress of an upload";
    const DESCRIPTION: &'static str = "Returns the declared size, received bytes and expiry.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

// Uploads are gated by a grant per kind. The registry checks content.read
// (held by every role that can write content or maps); each handler then
// checks the kind's own grant.
fn authorize_record(ctx: &Context, kind: UploadKind) -> Result<(), ApiError> {
    authorize(&ctx.principal, kind)
}

impl Mutation for Begin {
    fn preview(
        &self,
        ctx: &Context,
        input: &BeginInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        authorize_record(ctx, input.kind)?;
        check_name(&input.name)?;
        let uploads = Uploads::from_context(ctx);
        let limits = &uploads.limits();
        let limit = input.kind.limit(limits);
        if input.size == 0 {
            return Err(invalid("The file is empty"));
        }
        if input.size > limit {
            return Err(too_large(limit));
        }
        let max = limits.part_bytes.saturating_mul(limits.max_parts as u64);
        if input.size > max {
            return Err(too_large(max));
        }
        let used = used(tx, &ctx.principal.scope, input.kind)?;
        let quota = input.kind.quota(limits);
        if used.saturating_add(input.size) > quota {
            return Err(quota_used(quota));
        }
        let session = session_key(&ctx.principal);
        let mut open = 0;
        let mut pending = 0;
        tx.visit(FILES, |_, row| {
            if row.value.scope == ctx.principal.scope {
                pending += 1;
                open += usize::from(row.value.done.is_none() && row.value.session == session);
            }
            Ok(())
        })?;
        if open >= limits.per_session {
            return Err(busy(limits.per_session));
        }
        if pending >= limits.pending_per_scope {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "This network has too many unused uploads. Register them or wait until they expire.",
            ));
        }
        Ok(Preview {
            observed: json!({ "used": used, "open": open, "pending": pending }),
            impact: Impact {
                changes: json!({ "kind": input.kind, "size": input.size }),
                resources: vec![ctx.principal.scope.clone()],
                recovery: vec![
                    "Unused uploads expire on their own; upload.abort removes one at once.".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: BeginInput,
        tx: &mut WriteTx,
    ) -> Result<UploadState, ApiError> {
        let uploads = Uploads::from_context(ctx);
        let now = Timestamp::now();
        let pending = Pending {
            git: None,
            scope: ctx.principal.scope.clone(),
            kind: input.kind,
            name: input.name,
            owner: ctx.principal.id.clone(),
            session: session_key(&ctx.principal),
            created: now,
            expires: now
                .checked_add(uploads.limits().ttl)
                .ok_or_else(unavailable)?,
            declared: input.size,
            parts: Vec::new(),
            received: 0,
            done: None,
        };
        let id = FileUploadId::generate();
        tx.put(FILES, &id, &pending, Some(0))?;
        Ok(state(id, &pending, &uploads))
    }

    fn audit_target(output: &UploadState, _: &Impact) -> String {
        output.upload.to_string()
    }
}

/// Chunk bytes staged in prepare, outside the writer. The slot keeps the
/// sweep from collecting the chunk until the request ends.
struct Staged {
    result: Result<(BlobId, u64), ApiError>,
    _slot: Slot,
}

impl Mutation for Append {
    fn normalized_input(input: &AppendInput, _: &Value) -> Result<Value, ApiError> {
        // Fingerprint the chunk by digest rather than storing it in plans.
        let bytes = decode_chunk(input, usize::MAX)?;
        Ok(json!({
            "upload": input.upload,
            "offset": input.offset,
            "digest": BlobId::digest(&bytes).to_string(),
        }))
    }

    fn prepare(&self, ctx: &Context, input: &AppendInput) -> Result<Context, ApiError> {
        let uploads = Uploads::from_context(ctx);
        let slot = uploads.enter(&session_key(&ctx.principal))?;
        let staged = decode_chunk(input, uploads.limits().chunk_bytes).and_then(|bytes| {
            let blob = upload_blobs(&store(ctx)?)?
                .put(&bytes)
                .map_err(|_| unavailable())?;
            Ok((blob, bytes.len() as u64))
        });
        Ok(ctx.clone().with_service(Staged {
            result: staged,
            _slot: slot,
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &AppendInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let row = record(tx, &ctx.principal, input.upload)?;
        authorize_record(ctx, row.value.kind)?;
        let uploads = Uploads::from_context(ctx);
        let bytes = decode_chunk(input, uploads.limits().chunk_bytes)?;
        if row.value.done.is_some() || row.value.session != session_key(&ctx.principal) {
            return Err(not_found());
        }
        if input.offset != row.value.received {
            return Err(invalid(format!(
                "Send the chunk at offset {}",
                row.value.received
            )));
        }
        row.value.check_part_limit(uploads.limits().max_parts)?;
        if row.value.received + bytes.len() as u64 > row.value.declared {
            return Err(invalid("The chunk goes past the declared size"));
        }
        Ok(Preview {
            observed: json!({ "version": row.version }),
            impact: Impact {
                changes: json!({ "offset": input.offset, "bytes": bytes.len() }),
                resources: vec![input.upload.to_string()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: AppendInput,
        tx: &mut WriteTx,
    ) -> Result<UploadState, ApiError> {
        let (blob, len) = ctx.service::<Staged>()?.result.clone()?;
        append(
            tx,
            &ctx.principal,
            input.upload,
            input.offset,
            blob,
            len,
            &Uploads::from_context(ctx),
        )
    }

    fn audit_target(output: &UploadState, _: &Impact) -> String {
        output.upload.to_string()
    }
}

fn decode_chunk(input: &AppendInput, limit: usize) -> Result<Vec<u8>, ApiError> {
    // Bound the encoded text before decoding it.
    let encoded = (limit.saturating_add(2) / 3)
        .saturating_mul(4)
        .saturating_add(4);
    if input.data_base64.len() > encoded {
        return Err(invalid(format!(
            "A chunk may hold at most {} decoded bytes",
            human(limit as u64)
        )));
    }
    let bytes = STANDARD
        .decode(&input.data_base64)
        .map_err(|_| invalid("Send the chunk as standard base64"))?;
    if bytes.len() > limit {
        return Err(invalid(format!(
            "A chunk may hold at most {} decoded bytes",
            human(limit as u64)
        )));
    }
    if bytes.is_empty() {
        return Err(invalid("The chunk is empty"));
    }
    Ok(bytes)
}

fn incomplete(row: &Pending) -> ApiError {
    invalid(format!(
        "Received {} of {} bytes. Send the rest before finishing.",
        row.received, row.declared
    ))
}

/// Concatenated bytes staged in prepare, and for a world its staged map upload.
type StagedMap = Option<(UploadId, Vec<Finding>)>;
struct Joined {
    result: Result<(BlobId, u64, StagedMap), ApiError>,
    _slot: Option<Slot>,
}

impl Mutation for Finish {
    fn prepare(&self, ctx: &Context, input: &HandleInput) -> Result<Context, ApiError> {
        let store = store(ctx)?;
        let mut slot = None;
        let joined = (|| {
            let row = store
                .read(|tx| Ok(record(tx, &ctx.principal, input.upload)?))?
                .value;
            if row.done.is_some() || row.session != session_key(&ctx.principal) {
                return Err(not_found());
            }
            if row.received != row.declared {
                return Err(incomplete(&row));
            }
            slot = Some(Uploads::from_context(ctx).enter(&row.session)?);
            let blobs = upload_blobs(&store)?;
            let mut files = Vec::with_capacity(row.parts.len());
            for part in &row.parts {
                files.push(blobs.open_verified(part.blob).map_err(|_| unavailable())?);
            }
            let reader = files.into_iter().fold(
                Box::new(std::io::empty()) as Box<dyn Read>,
                |all, file| -> Box<dyn Read> { Box::new(all.chain(file)) },
            );
            let blob = blobs
                .clone()
                .with_max_bytes(row.declared)
                .put_reader(reader)
                .map_err(|_| unavailable())?;
            // Map staging writes on its own; it cannot run inside the commit.
            let map = match row.kind {
                UploadKind::World => Some(stage_world(&store, &ctx.principal, blob)?),
                UploadKind::Asset | UploadKind::Part => None,
            };
            Ok((blob, row.received, map))
        })();
        Ok(ctx.clone().with_service(Joined {
            result: joined,
            _slot: slot,
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &HandleInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let row = record(tx, &ctx.principal, input.upload)?;
        authorize_record(ctx, row.value.kind)?;
        if row.value.done.is_some() || row.value.session != session_key(&ctx.principal) {
            return Err(not_found());
        }
        if row.value.received != row.value.declared {
            return Err(incomplete(&row.value));
        }
        Ok(Preview {
            observed: json!({ "version": row.version }),
            impact: Impact {
                changes: json!({ "kind": row.value.kind, "size": row.value.declared }),
                resources: vec![input.upload.to_string()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: HandleInput,
        tx: &mut WriteTx,
    ) -> Result<UploadReceipt, ApiError> {
        let (blob, size, map) = ctx.service::<Joined>()?.result.clone()?;
        let row = record(tx, &ctx.principal, input.upload)?;
        let mut pending = row.value;
        pending.parts.clear();
        pending.done = Some(Done { blob, size });
        if let Some((map_upload, findings)) = map {
            // The ZIP is never needed again once the world is staged.
            tx.delete(FILES, &input.upload, Some(row.version))?;
            return Ok(UploadReceipt {
                upload: None,
                kind: UploadKind::World,
                size,
                digest: blob.to_string(),
                expires_at: None,
                map_upload: Some(map_upload),
                findings,
            });
        }
        tx.put(FILES, &input.upload, &pending, Some(row.version))?;
        Ok(UploadReceipt {
            upload: Some(input.upload),
            kind: pending.kind,
            size,
            digest: blob.to_string(),
            expires_at: Some(pending.expires),
            map_upload: None,
            findings: Vec::new(),
        })
    }

    fn audit_target(output: &UploadReceipt, _: &Impact) -> String {
        output.digest.clone()
    }
}

impl Mutation for Abort {
    fn preview(
        &self,
        ctx: &Context,
        input: &HandleInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let row = record(tx, &ctx.principal, input.upload)?;
        authorize_record(ctx, row.value.kind)?;
        Ok(Preview {
            observed: json!({ "version": row.version }),
            impact: Impact {
                changes: json!({ "removed": input.upload }),
                resources: vec![input.upload.to_string()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: HandleInput,
        tx: &mut WriteTx,
    ) -> Result<Value, ApiError> {
        consume(tx, &ctx.principal, input.upload)?;
        Ok(json!({ "removed": input.upload }))
    }
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: HandleInput) -> Result<UploadState, ApiError> {
        let store = store(ctx)?;
        let row = store
            .read(|tx| Ok(record(tx, &ctx.principal, input.upload)?))?
            .value;
        authorize_record(ctx, row.kind)?;
        Ok(state(input.upload, &row, &Uploads::from_context(ctx)))
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Begin)?;
    registry.register_mutation(Append)?;
    registry.register_mutation(Finish)?;
    registry.set_budget(Finish::NAME, FINISH_BUDGET);
    registry.register_mutation(Abort)?;
    registry.register_read(Get)?;
    // The host's job loop removes expired uploads and their bytes with the
    // limits the host configured, and sees the same in-flight streams.
    let uploads = registry.uploads.clone();
    registry
        .maintenance
        .push(Box::new(move |store: &Store, _: Timestamp| {
            uploads.sweep_inner(store, true).map(|_| ())
        }));
    Ok(())
}

#[cfg(test)]
mod expiry_tests {
    use super::*;

    #[test]
    fn failed_unpin_keeps_the_expiry_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(dir.path()).unwrap();
        let maps = MapStore::new(db.clone());
        let world = maps.stage_new(atoll_world::Generator::Flat).unwrap();
        let id = maps.stage_upload("test", &world).unwrap();
        // Make one pin unreadable, as if a batch index were damaged.
        let checks = Table::<UploadId, Value>::new("world.upload_checks", 1);
        let staged = StagedWorld {
            scope: "test".into(),
            expires: Timestamp::now(),
        };
        let other = maps.stage_upload("test", &world).unwrap();
        let consumed = maps.stage_upload("test", &world).unwrap();
        maps.discard_upload("test", consumed).unwrap();
        let saved = db
            .write(|tx| {
                let saved = tx.get(checks, &id)?.unwrap().value;
                tx.put(checks, &id, &Value::Null, None)?;
                for upload in [id, other, consumed] {
                    tx.put(STAGED, &upload, &staged, Some(0))?;
                }
                Ok(saved)
            })
            .unwrap();
        let uploads = Uploads::default();
        assert!(uploads.sweep(&db).is_err());
        assert!(db.read(|tx| tx.get(STAGED, &id)).unwrap().is_some());
        for upload in [other, consumed] {
            assert!(db.read(|tx| tx.get(STAGED, &upload)).unwrap().is_none());
            assert!(matches!(
                maps.check_upload("test", upload, None),
                Err(WorldError::NotFound)
            ));
        }
        db.write(|tx| tx.put(checks, &id, &saved, None)).unwrap();
        uploads.sweep(&db).unwrap();
        assert!(db.read(|tx| tx.get(STAGED, &id)).unwrap().is_none());
        assert!(matches!(
            maps.check_upload("test", id, None),
            Err(WorldError::NotFound)
        ));
    }
}
