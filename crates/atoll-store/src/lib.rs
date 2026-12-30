//! Transactional metadata, a durable outbox and immutable blobs for one data directory.
//!
//! JSON keeps small metadata records inspectable and lets migrations work with old
//! field names without compiling every historical Rust type. It costs more space
//! than postcard. Use strings for integers outside JSON Value's 64-bit integer
//! range and keep bulk bytes in the separate BLAKE3 store.
//!
//! Open the directory once and clone the handle. Database closures run synchronously
//! and must stay short. Use a blocking worker when calling them from async services.
//! Stage and verify blobs before writing references. Include pending publications
//! in the roots supplied to garbage collection.
//!
//! ```
//! use atoll_store::{Store, Storage, Table, ReadTransaction, WriteTransaction};
//! # fn example(data: &std::path::Path) -> atoll_store::Result<()> {
//! const COUNTS: Table<str, u32> = Table::new("counts", 1);
//! let store = Store::open(data)?;
//! store.write(|tx| {
//!     tx.put(COUNTS, "ready", &3, Some(0))?;
//!     tx.append("capacity.changed", 3)?;
//!     Ok(())
//! })?;
//! let row = store.read(|tx| tx.get(COUNTS, "ready"))?;
//! assert_eq!(row.map(|row| row.value), Some(3));
//! # Ok(()) }
//! # example(tempfile::tempdir()?.path())?;
//! # Ok::<(), atoll_store::Error>(())
//! ```

pub mod backup;
mod blob;
mod dump;
pub mod edits;
mod embedded;
mod error;
pub mod insights;
mod migrations;
mod outbox;
pub mod parts;

use std::{marker::PhantomData, ops::ControlFlow};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

pub use blob::{
    BlobError, BlobHold, BlobId, BlobStore, DEFAULT_BLOB_MAX_BYTES, RUNTIME_ARTIFACT_MAX_BYTES,
};
pub use dump::DumpSummary;
pub use embedded::{DATABASE, FORMAT, Snapshot, Store, View, WriteTx};
pub use error::{Error, Result};
pub use migrations::{Batch, MigrationState, Reversibility, StoreMigration};
pub use outbox::{Event, EventStream, Subscription};

/// A logical table identified on disk by a unique name and a positive schema
/// version. Use one declaration per name. Keys need a deterministic, unambiguous
/// JSON representation (e.g. an Atoll ID, integer, string or tuple).
#[derive(Debug)]
pub struct Table<K: ?Sized, V> {
    /// Stable name shared by every schema version of this table.
    pub name: &'static str,
    /// Expected schema, independent of individual record revisions.
    pub schema_version: u32,
    marker: PhantomData<fn(&K) -> V>,
}

impl<K: ?Sized, V> Table<K, V> {
    /// Declare a table. Its first write or migration creates it at this version.
    pub const fn new(name: &'static str, schema_version: u32) -> Self {
        Self {
            name,
            schema_version,
            marker: PhantomData,
        }
    }
}

impl<K: ?Sized, V> Copy for Table<K, V> {}

impl<K: ?Sized, V> Clone for Table<K, V> {
    fn clone(&self) -> Self {
        *self
    }
}

/// A value and its opaque, nonzero optimistic concurrency token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record<V> {
    /// Pass this back as the expected version to guard a change.
    pub version: u64,
    /// Decoded value in the declared schema.
    pub value: V,
}

/// One pure JSON transformation from schema `from` to `from + 1`.
/// Keep each step deterministic and free of external side effects.
pub struct Migration {
    /// Version this step accepts.
    pub from: u32,
    /// Transform a single row. An error aborts the whole upgrade.
    pub transform: fn(Value) -> Result<Value>,
}

/// A consistent snapshot, also available inside a write transaction.
pub trait ReadTransaction {
    /// True while the shared writer is held. Expensive preparation must
    /// run against a read snapshot before entering that transaction.
    fn is_writer(&self) -> bool {
        false
    }

    /// Changes with every committed change of this table, and with nothing
    /// else. Compare it to reuse a result derived from the whole table.
    /// `None` where the state can still change, as in a writer.
    fn table_state<K: ?Sized, V>(&self, _table: Table<K, V>) -> Result<Option<(u64, u64)>> {
        Ok(None)
    }

    /// Visit rows in encoded key order, one at a time in this snapshot.
    /// Collect keys first if a subsequent write needs to prune selected rows.
    fn visit<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        visit: impl FnMut(K::Owned, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        K::Owned: DeserializeOwned;

    /// Visit only the rows whose pair key starts with `first`, in encoded key
    /// order, such as those of one network. Adapters read no other rows; this
    /// default filters a full visit.
    fn visit_group<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        visit: impl FnMut(B, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + DeserializeOwned,
        V: DeserializeOwned,
    {
        self.visit_group_prefix(table, first, usize::MAX, visit)
    }

    /// Get at most the first `limit` rows of a group in encoded key order.
    /// The embedded adapter stops reading as soon as the limit is reached.
    fn visit_group_prefix<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        limit: usize,
        mut visit: impl FnMut(B, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + DeserializeOwned,
        V: DeserializeOwned,
    {
        let wanted = serde_json::to_vec(first)?;
        let mut count = 0;
        self.visit(table, |(group, key): (A, B), row| {
            if count < limit && serde_json::to_vec(&group)? == wanted {
                visit(key, row)?;
                count += 1;
            }
            Ok(())
        })
    }

    /// Visit rows of a group in encoded key order, starting at `from`, until
    /// `visit` breaks. `from` need not exist. Keys compare as encoded, so give
    /// numbers a fixed width. The embedded adapter reads no row before `from`
    /// and none after the break.
    fn visit_group_from<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        from: Option<&B>,
        mut visit: impl FnMut(B, Record<V>) -> Result<ControlFlow<()>>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + Serialize + DeserializeOwned,
        V: DeserializeOwned,
    {
        let start = from.map(serde_json::to_vec).transpose()?;
        let mut done = false;
        self.visit_group(table, first, |key, row| {
            if !done && (start.is_none() || start <= Some(serde_json::to_vec(&key)?)) {
                done = visit(key, row)?.is_break();
            }
            Ok(())
        })
    }

    /// Collect a small typed table. Prefer [Self::visit] for large data sets.
    fn scan<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
    ) -> Result<Vec<(K::Owned, Record<V>)>>
    where
        K::Owned: DeserializeOwned,
    {
        let mut rows = Vec::new();
        self.visit(table, |key, record| {
            rows.push((key, record));
            Ok(())
        })?;
        Ok(rows)
    }

    /// Last outbox sequence visible in this very snapshot, or zero for an
    /// empty log. Pass to [Storage::subscribe_from] after reading initial
    /// state in the same closure, even if a writer commits before subscribing.
    fn outbox_tail(&self) -> Result<u64>;

    /// Read a value, returning `None` for an absent key or uncreated table.
    /// A schema mismatch is an error even if the key is absent.
    fn get<K: Serialize + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        key: &K,
    ) -> Result<Option<Record<V>>>;

    /// Inspect the installed schema even when the caller uses a newer declaration.
    fn schema_version(&self, name: &str) -> Result<Option<u32>>;
}

/// Mutations see earlier changes in the same closure. For both put and delete,
/// `None` permits any version, `Some(0)` requires absence and `Some(v)` requires
/// that exact revision. A stale revision yields [`Error::Conflict`].
pub trait WriteTransaction: ReadTransaction {
    /// Insert or replace a row, returning a fresh revision. The encoded value
    /// must be readable as `V` before it may replace a previously valid row.
    fn put<K: Serialize + ?Sized, V: Serialize + DeserializeOwned>(
        &mut self,
        table: Table<K, V>,
        key: &K,
        value: &V,
        expected_version: Option<u64>,
    ) -> Result<u64>;

    /// Remove a row and return whether it was present.
    fn delete<K: Serialize + ?Sized, V>(
        &mut self,
        table: Table<K, V>,
        key: &K,
        expected_version: Option<u64>,
    ) -> Result<bool>;

    /// Stage an outgoing event. Its sequence becomes durable only on commit.
    fn append(&mut self, topic: &str, payload: impl Serialize) -> Result<u64>;
}

/// Transaction and recovery contract shared by storage adapters.
pub trait Storage: Clone + Send + Sync + 'static {
    /// Snapshot passed to a reader.
    type Reader: ReadTransaction;
    /// Exclusive transaction passed to a writer.
    type Writer: WriteTransaction;
    /// Resumable committed event stream.
    type Events: EventStream;

    /// Read a consistent snapshot without blocking concurrent writes.
    fn read<T>(&self, f: impl FnOnce(&Self::Reader) -> Result<T>) -> Result<T>;

    /// Atomically commit the closure's writes and events on success. Propagate
    /// failures with `?` to roll everything back. Never nest write closures.
    #[track_caller]
    fn write<T>(&self, f: impl FnOnce(&mut Self::Writer) -> Result<T>) -> Result<T>;

    /// Apply consecutive steps in one transaction, preserving keys and revisions.
    /// Already installed steps are skipped. A new table starts at the target
    /// version. Rerun after interruption. Downgrades require a matching backup
    /// of the database and reachable blobs, restored with the old binary.
    fn migrate<K: ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        steps: &[Migration],
    ) -> Result<()>;

    /// Replay every event strictly after the last processed sequence, then wait
    /// for new commits. Start with zero for the entire log.
    fn subscribe_from(&self, after: u64) -> Self::Events;

    /// Trusted local directory for this installation's outbox key material.
    /// Files here are outside both the logical database and the blob namespace.
    fn data_dir(&self) -> &std::path::Path;

    /// Content-addressed bytes associated with this store.
    fn blobs(&self) -> &BlobStore;
}
