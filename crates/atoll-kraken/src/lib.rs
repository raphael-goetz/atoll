//! Network-scoped authoring, review, immutable release storage and distribution.
//!
//! A [Kraken] handle operates on one network in the control process. Give it
//! an already-open store. Calls are synchronous and belong on a blocking worker
//! in async services. The caller must authorize the operation and its scope.
//! Supply authenticated account IDs, restrict draft edits to their author,
//! and authorize access to all three payloads before exposing edit conflicts.
//! Authoring heads are independent of every published environment.
//! See [builtin] for editor schemas and [builtin::validation] for the pure
//! checks shared with Studio. On wasm32 only the editor and validation APIs
//! are built. Persistence, publication and the runtime SDK are native.
//!
//! ```
//! use atoll_kraken::{DraftEdit, Kraken, ReviewDecision, Schema};
//! use atoll_store::Store;
//! use atoll_types::{AccountId, NetworkId};
//! use serde_json::json;
//!
//! # let dir = tempfile::tempdir()?;
//! # let store = Store::open(dir.path())?;
//! let cms = Kraken::new(store, NetworkId::generate());
//! cms.register_schema(Schema::new("message", 1, json!({"type": "string"})))?;
//! let greeting = cms.create("hub:greeting".parse()?, "message", 1, json!("Hello"))?;
//! let pin = greeting.reference();
//! cms.update(pin.id, pin.revision, 1, json!("Welcome"))?;
//! assert_eq!(cms.get(pin.id, Some(pin.revision))?, Some(greeting));
//!
//! let author = AccountId::generate();
//! let draft = cms.create_draft("dev", "First greeting", author)?;
//! let draft = cms.save_draft(draft.id, draft.edit_version, &[DraftEdit::Pin(pin)])?;
//! let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
//! let dev = cms.publish(draft.id, candidate.digest, author)?;
//! assert_eq!(dev.content[&pin.id].reference(), pin);
//!
//! let transfer = cms.promote(dev.release, "production", author)?;
//! let candidate = cms.submit_draft(transfer.id, transfer.edit_version)?;
//! cms.review(transfer.id, candidate.digest, AccountId::generate(), ReviewDecision::Approve)?;
//! let live = cms.publish(transfer.id, candidate.digest, author)?;
//! assert_eq!(live.digest, dev.digest);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## Publication
//!
//! Each network starts with empty `dev`, `staging` and `production` heads. The
//! first two allow solo publication. Production requires one independent vote.
//! Use [Kraken::configure_environment] to change these defaults.
//!
//! Stage exact saves, including renames and retirements, with [DraftEdit::Pin].
//! Submission automatically rebases disjoint edits onto the destination head.
//! Resolve overlapping changes with [Kraken::rebase_draft]. References first
//! use draft pins, then inherited pins, then live authoring revisions in one
//! snapshot. The resulting graph stays frozen through review. [Kraken::submit_with]
//! runs a caller-supplied compiler on that graph outside the writer. Reviewers
//! see the verified outputs and the exact proposed destination generation.
//!
//! [Kraken::publish] verifies the blobs again and commits only that candidate.
//! If the head or settings changed after submission, submit again for a new
//! review. Retry a successful publication with the same draft, candidate digest
//! and publisher to receive the original release. [Kraken::promote] and
//! [Kraken::rollback] open reviewable drafts with locked source snapshots.
//! [Kraken::restore_entries] selects a subset of prior pins. Use
//! [Kraken::semantic_diff] to compare a retained release with another release
//! or a draft. See `docs/development/kraken-history.md` for the review flow,
//! guarded rollout, [retention] and offline archives.
//!
//! The embedded handle defaults to system attribution for maintenance.
//! Use [Kraken::with_attribution] to attach a trusted actor and correlation
//! to direct writes. Operations derive these from authenticated requests.
//! [Kraken::mutation_history] reads committed evidence without payloads.
//!
//! ## Distribution
//!
//! The transport-independent [distribution::Hub] follows committed generations.
//! Use [distribution::drive] with typed streams or enable `websocket` and pass
//! an upgraded socket to `distribution::drive_websocket`. Derive a grant in
//! the authenticated network context before accepting the hello. Enable
//! `client` on servers and proxies for durable staging and typed match views.
//! Provision the offline projection fingerprint from [distribution::Grant::projection]
//! together with the local schema and freshness policy. The cache uses a
//! dedicated store, independent of the authoritative tables below.
//!
//! ## Storage layout
//!
//! All tables use version 1 of the `atoll-store` JSON encoding. Every key
//! starts with the network ID. The remaining key components are listed below.
//!
//! | Table | Key after network | Value |
//! | --- | --- | --- |
//! | `kraken.schemas` | schema ID, version | immutable [Schema] |
//! | `kraken.schema_index` | none | ordered schema IDs and versions |
//! | `kraken.search_version` | none | row version invalidating stale searches |
//! | `kraken.proposals` | draft ID | isolated proposed revisions, materialized only at publication |
//! | `kraken.briefs` | draft ID | optional author-supplied assumptions, source and questions |
//! | `kraken.keys` | exact current [ContentKey] | permanent content ID |
//! | `kraken.heads` | content ID | latest per-item revision number |
//! | `kraken.revisions` | content ID, revision | append-only [RevisionMetadata] |
//! | `kraken.members` | [ListFilter], optional content ID | previous/next live IDs, with a null ID for the list header |
//! | `kraken.blobs` | optional blob digest | next retained digest, with a null key component for the first digest |
//! | `kraken.environments` | none | named heads and settings |
//! | `kraken.drafts` | draft ID | [Draft], review history and publication receipt |
//! | `kraken.draft_edits` | draft ID, edit version | previous base and changes for conflict diagnostics |
//! | `kraken.candidates` | submission digest | immutable [Candidate] |
//! | `kraken.releases` | release ID | immutable [ReleaseManifest] |
//! | `kraken.generations` | environment, generation | immutable release ID |
//! | `kraken.release_audit` | release ID | [ReleaseAudit] with attribution subject to [privacy] |
//! | `kraken.distribution` | environment | replay floor and rollout policy |
//! | `kraken.consumers` | environment, consumer | [distribution::ConsumerStatus] |
//! | `kraken.consumer_index` | environment | assigned consumer identities |
//! | `kraken.inventory_count` | none | number of inventory rows |
//! | `kraken.inventory` | sequence | permanent identity, draft ID or candidate digest |
//! | `kraken.collected_releases` | release ID | deliberate gap in retained history |
//! | `kraken.audit_tail` | none | newest committed mutation sequence |
//! | `kraken.mutations` | sequence | [history::MutationAudit] |
//!
//! Each payload is a blob at the BLAKE3 digest of its [canonical_json] bytes.
//! This sorts object keys recursively, preserves arrays and strings, removes
//! insignificant whitespace and normalizes numbers, including signed zero.
//! The digest excludes identity, schema and other metadata. Stage bytes before
//! the transaction. An aborted write may leave an unreferenced blob. Include
//! [Kraken::retained_blobs] from every network and all in-flight writes in
//! the roots for any blob collection, with a grace period covering commit.
//!
//! Each schema registration or authored save commits with one durable outbox event. Topics
//! are `kraken.schema.registered` and `kraken.content.{created,updated,renamed,deleted}`.
//! Events identify the network, schema and schema version. Content events
//! also carry the ID, revision and digest, without payload bytes.
//! Each publication commits one `kraken.release.published` event carrying
//! network, environment, release, generation and manifest digest.

pub mod builtin;
mod canonical;
#[cfg(all(feature = "client", not(target_arch = "wasm32")))]
pub mod client;
#[cfg(not(target_arch = "wasm32"))]
mod conflicts;
#[cfg(not(target_arch = "wasm32"))]
pub mod distribution;
#[cfg(not(target_arch = "wasm32"))]
mod draft;
#[cfg(not(target_arch = "wasm32"))]
mod graph;
#[cfg(not(target_arch = "wasm32"))]
pub mod history;
#[cfg(not(target_arch = "wasm32"))]
mod index;
mod model;
#[cfg(not(target_arch = "wasm32"))]
pub mod operations;
#[cfg(unix)]
pub mod part_texts;
#[cfg(not(target_arch = "wasm32"))]
pub mod parts;
#[cfg(not(target_arch = "wasm32"))]
pub mod privacy;
#[cfg(not(target_arch = "wasm32"))]
mod publish;
#[cfg(not(target_arch = "wasm32"))]
mod release;
#[cfg(not(target_arch = "wasm32"))]
mod restore;
#[cfg(not(target_arch = "wasm32"))]
pub mod retention;
mod schema;
#[cfg(not(target_arch = "wasm32"))]
mod storage;

#[cfg(not(target_arch = "wasm32"))]
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(not(target_arch = "wasm32"))]
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTransaction};
use atoll_types::ApiError;
#[cfg(not(target_arch = "wasm32"))]
use atoll_types::{ContentId, Cursor, ErrorCode, NetworkId, Page, ReleaseId};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};

pub use canonical::canonical_json;
#[cfg(not(target_arch = "wasm32"))]
pub use draft::{Draft, DraftEdit, DraftId, DraftStatus, Review, ReviewDecision};
#[cfg(not(target_arch = "wasm32"))]
pub use index::{ListFilter, REFERENCE_INDEX};
pub use model::{ContentKey, Dependency, InvalidKey, RevisionRef};
#[cfg(not(target_arch = "wasm32"))]
pub use model::{ContentRevision, RevisionMetadata};
#[cfg(not(target_arch = "wasm32"))]
pub use publish::Candidate;
#[cfg(not(target_arch = "wasm32"))]
pub use release::{
    BuildOutput, Compatibility, Environment, EnvironmentSettings, ReleaseAudit, ReleaseDiff,
    ReleaseKind, ReleaseManifest, ReviewPolicy, RevisionChange, adopt_environment, library_file,
};
pub use schema::{EditorMetadata, FieldHint, Schema};

#[cfg(not(target_arch = "wasm32"))]
use schema::invalid;
#[cfg(not(target_arch = "wasm32"))]
use storage::{Change, KEYS, SCHEMAS};

/// An operation result with a typed error code and redacted diagnostic details.
pub type Result<T> = std::result::Result<T, ApiError>;

/// The largest permitted list or history page.
pub const MAX_PAGE_SIZE: usize = 100;

/// A cloneable handle to the authored content of exactly one network.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub struct Kraken<S = Store> {
    store: S,
    network: NetworkId,
    attribution: history::Attribution,
    binding_permissions: HashSet<String>,
    in_use: BTreeSet<ReleaseId>,
    servers: Vec<operations::ServerDelivery>,
    release_check: Option<Arc<ReleaseCheck>>,
    operations: Option<Arc<BTreeSet<String>>>,
    verified: Option<Arc<Verified>>,
}

/// Releases whose files and definitions were checked. Give a handle one with
/// [Kraken::with_verified], run the decision, [close](Self::close) it and run
/// the decision again inside the write transaction. That one then compares no
/// file with its digest, which could take long while every other write waits.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub struct Verified {
    done: Mutex<HashSet<BlobId>>,
    closed: AtomicBool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Verified {
    /// Refuse every release that was not checked until now.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn done(&self) -> MutexGuard<'_, HashSet<BlobId>> {
        self.done.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn contains(&self, check: BlobId) -> Result<bool> {
        if self.done().contains(&check) {
            return Ok(true);
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(release::conflict(
                "the content changed at the same moment, create a new plan",
            ));
        }
        Ok(false)
    }
}

/// A changeset that asks for review, with everything it would release.
#[cfg(not(target_arch = "wasm32"))]
pub struct ProposedRelease<'a> {
    /// Replacement authorized by this import, if it changes a part's files.
    pub part_files: Option<&'a parts::FileChange>,
    /// Complete resolved graph, including pending edits of the draft.
    pub content: &'a BTreeMap<ContentId, RevisionMetadata>,
    /// Release that this one would follow in its environment.
    pub parent: Option<ReleaseId>,
    /// Earlier release that a partial restore takes entries from.
    pub restores: Option<ReleaseId>,
}

/// Host check of a proposed release. It returns the files of the asset
/// library that the release uses, by path, or `None` if the release keeps a
/// pack whose files nobody recorded. See [Kraken::with_release_check].
#[cfg(not(target_arch = "wasm32"))]
pub type ReleaseCheck =
    dyn Fn(&ProposedRelease<'_>) -> Result<Option<BTreeMap<String, BlobId>>> + Send + Sync;

#[cfg(not(target_arch = "wasm32"))]
impl<S: Storage> Kraken<S> {
    /// Bind operations to this network, including schema lookups and references.
    pub fn new(store: S, network: NetworkId) -> Self {
        Self {
            store,
            network,
            attribution: history::Attribution::system(),
            binding_permissions: HashSet::new(),
            in_use: BTreeSet::new(),
            servers: Vec::new(),
            release_check: None,
            operations: None,
            verified: None,
        }
    }

    /// Remember which releases were checked. See [Verified].
    pub fn with_verified(mut self, verified: Arc<Verified>) -> Self {
        self.verified = Some(verified);
        self
    }

    /// Check every changeset with the host's pack compiler before it can enter
    /// review. Only the host knows the asset files that entries refer to. The
    /// check sees the entries that the release would hold, including those
    /// that came in through a reference, and names the entry at fault in the
    /// details of its error. It may run inside a write transaction, so it must
    /// only read.
    ///
    /// The release is bound to the files that the check returns, see
    /// [library_file]. Its digest covers them, it keeps their bytes, and it
    /// takes them along into another environment. A handle without a check
    /// looks at definitions and references only, and it cannot submit a
    /// changeset on top of a release with files.
    pub fn with_release_check(
        mut self,
        check: impl Fn(&ProposedRelease<'_>) -> Result<Option<BTreeMap<String, BlobId>>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.release_check = Some(Arc::new(check));
        self
    }

    /// Name every operation that a click could run. Saving or submitting an
    /// action with another name is refused. A handle without the names
    /// accepts each well-formed one, and the click then does nothing.
    pub fn with_operations(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.operations = Some(Arc::new(names.into_iter().collect()));
        self
    }

    fn check_operations(&self, id: ContentId, schema: &str, payload: &Value) -> Result<()> {
        use builtin::{FURNITURE, HOLOGRAM, MENU, NPC};
        let Some(known) = &self.operations else {
            return Ok(());
        };
        if !matches!(schema, MENU | NPC | HOLOGRAM | FURNITURE) {
            return Ok(());
        }
        match builtin::named_operations(payload)
            .into_iter()
            .find(|(_, name)| !known.contains(*name))
        {
            None => Ok(()),
            Some((path, _)) => Err(schema::field_error(
                id,
                &path,
                "no operation that makes a change has this name",
            )),
        }
    }

    /// Protect releases that other domains depend on, such as those that
    /// deployed servers run, from [Self::plan_retention] and from
    /// [Self::apply_retention]. Read them in the transaction that collects.
    /// Releases that this network no longer retains are ignored.
    pub fn with_releases_in_use(mut self, releases: BTreeSet<ReleaseId>) -> Self {
        self.in_use = releases;
        self
    }

    /// Include the host's supervised servers in the delivery display. These
    /// consumers follow group assignments and never count as gate subscribers.
    pub fn with_server_delivery(mut self, servers: Vec<operations::ServerDelivery>) -> Self {
        self.servers = servers;
        self
    }

    /// Set the exact effective grants for authoring interaction bindings.
    /// Supply trusted, network-scoped grants for this call, after delegation
    /// checks. A fresh handle has no binding permissions.
    pub fn with_binding_permissions(
        mut self,
        permissions: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.binding_permissions = permissions.into_iter().map(Into::into).collect();
        self
    }

    /// Check a self-contained schema and reserve its version permanently.
    /// A duplicate version is a conflict, even before its first use.
    pub fn register_schema(&self, schema: Schema) -> Result<()> {
        self.install_schemas(&[schema], false)
    }

    fn install_schemas(&self, schemas: &[Schema], allow_identical: bool) -> Result<()> {
        for schema in schemas {
            schema.check()?;
        }
        self.store.write(|tx| {
            let before = tx.get(operations::CATALOG, &self.network)?.map(|r| r.value);
            install(tx, self.network, schemas, allow_identical)?;
            let after = tx.get(operations::CATALOG, &self.network)?.map(|r| r.value);
            if before != after {
                history::record(
                    tx,
                    self.network,
                    self.attribution.clone(),
                    "kraken.schema.register",
                    &self.network,
                    &before,
                    &after,
                )?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Read one exact definition, including versions used only in history.
    pub fn schema(&self, id: &str, version: u32) -> Result<Option<Schema>> {
        let key = (self.network, id.to_owned(), version);
        Ok(self
            .store
            .read(|tx| tx.get(SCHEMAS, &key))?
            .map(|row| row.value))
    }

    /// Mint a permanent ID and save revision one under a unique network key.
    pub fn create(
        &self,
        key: ContentKey,
        schema: &str,
        schema_version: u32,
        payload: Value,
    ) -> Result<ContentRevision> {
        let schema = self.authored_schema(schema, schema_version)?;
        self.save(ContentId::generate(), key, None, schema, payload)
    }

    /// Replace a payload at the expected head. A version upgrade must have a
    /// declared migration from the current version. Supply the migrated value.
    pub fn update(
        &self,
        id: ContentId,
        expected_revision: u64,
        schema_version: u32,
        payload: Value,
    ) -> Result<ContentRevision> {
        let current = self.current(id, expected_revision)?;
        let schema = self.authored_schema(&current.schema, schema_version)?;
        schema.check_migration(id, current.schema_version)?;
        self.save(id, current.key, Some(expected_revision), schema, payload)
    }

    /// Save a new key and release the old key atomically. References keep the
    /// same ID and historical revisions keep their original keys.
    pub fn rename(
        &self,
        id: ContentId,
        expected_revision: u64,
        key: ContentKey,
    ) -> Result<ContentRevision> {
        let mut current = self.current(id, expected_revision)?;
        if current.key == key {
            return Err(invalid("choose a different content key"));
        }
        let old = std::mem::replace(&mut current.key, key);
        self.retain_payload(current, Change::Renamed(old))
    }

    /// Permanently retire an identity and its final key after removing all
    /// live references. Exact historical reads still resolve it.
    pub fn delete(&self, id: ContentId, expected_revision: u64) -> Result<ContentRevision> {
        let mut current = self.current(id, expected_revision)?;
        current.tombstone = true;
        self.retain_payload(current, Change::Deleted)
    }

    /// Resolve a permanent ID at the given revision, or the latest with `None`.
    pub fn get(&self, id: ContentId, revision: Option<u64>) -> Result<Option<ContentRevision>> {
        let row = self
            .store
            .read(|tx| storage::lookup(tx, self.network, id, revision))?;
        self.hydrate(row)
    }

    /// Resolve the **current** key to an ID, then load that ID's requested
    /// revision in the same snapshot. Its historical key may be different.
    pub fn get_by_key(
        &self,
        key: &ContentKey,
        revision: Option<u64>,
    ) -> Result<Option<ContentRevision>> {
        let row = self.store.read(|tx| {
            let Some(id) = tx.get(KEYS, &(self.network, key.clone()))? else {
                return Ok(None);
            };
            storage::lookup(tx, self.network, id.value, revision)
        })?;
        self.hydrate(row)
    }

    /// List live heads in order of joining this schema, namespace or set of
    /// entries referring to a target.
    /// Pass 1 to [MAX_PAGE_SIZE] and reuse the cursor only in the same scope.
    /// Restart pagination after a membership change invalidates a cursor.
    pub fn list(
        &self,
        filter: &ListFilter,
        limit: usize,
        cursor: Option<&Cursor>,
    ) -> Result<Page<RevisionMetadata>> {
        check_limit(limit)?;
        let valid = match filter {
            ListFilter::Schema(id) => schema::valid_id(id),
            ListFilter::Namespace(ns) => model::valid_component(ns),
            ListFilter::References(_) => true,
        };
        if !valid {
            return Err(invalid("provide an exact schema ID or namespace"));
        }
        Ok(self
            .store
            .read(|tx| storage::list(tx, self.network, filter, limit, cursor))?)
    }

    /// List saves newest first, including renames and retirement. The cursor
    /// continues towards older saves even if newer ones have since arrived.
    pub fn history(
        &self,
        id: ContentId,
        limit: usize,
        cursor: Option<&Cursor>,
    ) -> Result<Page<RevisionMetadata>> {
        check_limit(limit)?;
        Ok(self
            .store
            .read(|tx| storage::history(tx, self.network, id, limit, cursor))?)
    }

    /// Gather this network's payload, artifact and allocation digests, including
    /// all retained submissions and releases. Run off the request path. Union these
    /// roots with the other networks, domains and in-flight publications
    /// before running [atoll_store::BlobStore::gc] on a shared store.
    pub fn retained_blobs(&self) -> Result<HashSet<BlobId>> {
        Ok(self
            .store
            .read(|tx| storage::retained_blobs(tx, self.network))?)
    }

    fn require_schema(&self, id: &str, version: u32) -> Result<Schema> {
        self.schema(id, version)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown Kraken schema version"))
    }

    fn authored_schema(&self, id: &str, version: u32) -> Result<Schema> {
        if id == builtin::GAME && version == 1 {
            return Err(invalid("save games with schema version 2"));
        }
        if id == builtin::MAP {
            return Err(
                builtin::Problem::new("/schema", "import a verified world release").error(),
            );
        }
        self.require_schema(id, version)
    }

    fn current(&self, id: ContentId, expected: u64) -> Result<RevisionMetadata> {
        let entry = self
            .store
            .read(|tx| storage::lookup(tx, self.network, id, None))?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown content ID"))?;
        storage::check_expected(expected, entry.revision)?;
        if entry.tombstone {
            return Err(ApiError::new(ErrorCode::Conflict, "content is retired"));
        }
        Ok(entry)
    }

    fn save(
        &self,
        id: ContentId,
        key: ContentKey,
        parent: Option<u64>,
        schema: Schema,
        payload: Value,
    ) -> Result<ContentRevision> {
        // Validate the exact value that readers will decode, including number
        // normalization and serde_json's nesting limit. No writer is held here.
        let bytes = canonical_json(&payload).map_err(|_| invalid("cannot encode payload"))?;
        let payload =
            serde_json::from_slice(&bytes).map_err(|_| invalid("cannot decode payload"))?;
        let dependencies = schema.validate_with(
            &schema.validator()?,
            id,
            &payload,
            &|permission| self.binding_permissions.contains(permission),
            |edges, issues| {
                Ok(self.store.read(|tx| {
                    storage::check_edges(
                        tx,
                        self.network,
                        id,
                        parent.is_some(),
                        edges,
                        &BTreeMap::new(),
                        issues,
                    )
                })?)
            },
        )?;
        self.check_operations(id, &schema.id, &payload)?;
        if schema.id == builtin::GAME
            && let Some(previous) = parent
        {
            let current = self.current(id, previous)?;
            self.check_game_update(&current, &schema, &payload)?;
        }
        let digest = self
            .store
            .blobs()
            .put(&bytes)
            .map_err(atoll_store::Error::from)?;
        let entry = RevisionMetadata {
            id,
            key,
            revision: next_revision(parent.unwrap_or(0))?,
            schema: schema.id,
            schema_version: schema.version,
            parent,
            payload: (),
            dependencies,
            digest,
            tombstone: false,
        };
        let change = if parent.is_some() {
            Change::Updated
        } else {
            Change::Created
        };
        self.commit(entry, payload, change)
    }

    fn retain_payload(
        &self,
        mut entry: RevisionMetadata,
        change: Change,
    ) -> Result<ContentRevision> {
        entry.parent = Some(entry.revision);
        entry.revision = next_revision(entry.revision)?;
        let payload = self.payload(entry.digest)?;
        self.commit(entry, payload, change)
    }

    fn commit(
        &self,
        entry: RevisionMetadata,
        payload: Value,
        change: Change,
    ) -> Result<ContentRevision> {
        let action = match change {
            Change::Created => "kraken.content.create",
            Change::Updated => "kraken.content.update",
            Change::Renamed(_) => "kraken.content.rename",
            Change::Deleted => "kraken.content.delete",
        };
        self.store.write(|tx| {
            let before = storage::lookup(tx, self.network, entry.id, None)?;
            storage::append(tx, self.network, &entry, change)?;
            history::record(
                tx,
                self.network,
                self.attribution.clone(),
                action,
                &entry.id,
                &before,
                &entry,
            )
        })?;
        Ok(entry.attach(payload))
    }

    fn payload(&self, digest: BlobId) -> atoll_store::Result<Value> {
        Ok(serde_json::from_slice(&self.store.blobs().get(digest)?)?)
    }

    fn hydrate(&self, row: Option<RevisionMetadata>) -> Result<Option<ContentRevision>> {
        row.map(|entry| {
            let payload = self.payload(entry.digest)?;
            Ok(entry.attach(payload))
        })
        .transpose()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn install(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    schemas: &[Schema],
    allow_identical: bool,
) -> atoll_store::Result<()> {
    retention::initialize(tx, network)?;
    if !allow_identical {
        let managed = parts::versions(tx, network)?;
        if schemas
            .iter()
            .any(|schema| managed.contains_key(&schema.id))
        {
            return Err(
                schema::invalid("Update this type through the part that provides it").into(),
            );
        }
    }
    let mut catalog = tx
        .get(operations::CATALOG, &network)?
        .map(|r| r.value)
        .unwrap_or_default();
    let mut changed = false;
    for schema in schemas {
        changed |= catalog.insert((schema.id.clone(), schema.version));
        let key = (network, schema.id.clone(), schema.version);
        if allow_identical && let Some(saved) = tx.get(SCHEMAS, &key)? {
            if schema.matches_saved(&saved.value) {
                continue;
            }
            return Err(schema.conflict().into());
        }
        tx.put(SCHEMAS, &key, schema, Some(0))?;
        tx.append(
            "kraken.schema.registered",
            json!({
                "network": network, "schema": schema.id, "schema_version": schema.version,
            }),
        )?;
    }
    if changed {
        tx.put(operations::CATALOG, &network, &catalog, None)?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn next_revision(current: u64) -> Result<u64> {
    current
        .checked_add(1)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "revision exhausted"))
}

#[cfg(not(target_arch = "wasm32"))]
fn check_limit(limit: usize) -> Result<()> {
    if !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err(invalid("page size must be between 1 and 100"));
    }
    Ok(())
}
