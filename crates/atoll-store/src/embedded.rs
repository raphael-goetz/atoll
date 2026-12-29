use std::{
    ops::{Bound, ControlFlow},
    panic::Location,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{
    Serialize,
    de::{DeserializeOwned, IgnoredAny},
};
use tokio::sync::watch;

use crate::{
    BlobStore, Error, Migration, ReadTransaction, Record, Result, Storage, Subscription, Table,
    WriteTransaction, outbox,
};

// Per-table high water marks prevent a deleted and recreated key from accepting
// a stale revision. Neither deletion nor migration rewinds this counter.
pub(crate) const CATALOG: TableDefinition<&str, (u32, u64)> =
    TableDefinition::new("__atoll.catalog");
pub(crate) type Rows<'a> = TableDefinition<'a, &'static [u8], (u64, &'static [u8])>;
// Installation-wide facts such as the on-disk format version.
const META: TableDefinition<&str, u64> = TableDefinition::new("__atoll.meta");
const FORMAT_KEY: &str = "format";

/// On-disk format this binary writes. Raise it when a change of the reserved
/// tables or the row encoding would confuse an older binary; such a store is
/// then refused by older binaries instead of being misread.
pub const FORMAT: u64 = 1;

/// File name of the embedded database inside the data directory.
pub const DATABASE: &str = "atoll.redb";

/// A cloneable handle to the embedded database and its local blobs.
#[derive(Clone)]
pub struct Store {
    pub(crate) db: Arc<Database>,
    data: Arc<Path>,
    blobs: BlobStore,
    pub(crate) commits: watch::Sender<()>,
}

impl Store {
    /// Open or create `atoll.redb` and `blobs/` under a writable data directory.
    /// The database's exclusive writer lock enforces a single store owner.
    /// The page cache has a 32 MiB budget for the single-machine installation.
    /// A store written by a newer format is refused with [`Error::NewerStore`]
    /// before anything in it changes.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let data = path.as_ref();
        std::fs::create_dir_all(data)?;
        // Resolve once so the database, blobs and outbox keys keep the same
        // root even when the host was configured with a relative path.
        let data: Arc<Path> = data.canonicalize()?.into();
        let db = Database::builder()
            .set_cache_size(32 * 1024 * 1024)
            .create(data.join(DATABASE))?;
        let tx = db.begin_write()?;
        {
            let mut meta = tx.open_table(META)?;
            let found = meta.get(FORMAT_KEY)?.map(|row| row.value());
            match found {
                Some(found) if found > FORMAT => {
                    return Err(Error::NewerStore {
                        found,
                        supported: FORMAT,
                    });
                }
                // Stores created before format versioning are format 1.
                Some(found) if found == FORMAT => {}
                _ => {
                    meta.insert(FORMAT_KEY, FORMAT)?;
                }
            }
        }
        tx.open_table(CATALOG)?;
        tx.open_table(outbox::LOG)?;
        tx.commit()?;
        Ok(Self {
            db: Arc::new(db),
            // One store holds every object, so its ceiling is the runtime
            // artifact limit. Content that users supply is bounded where it
            // enters (pack compiler, world import, chat configuration).
            blobs: BlobStore::open(&data)?.for_runtime_artifacts(),
            data,
            commits: watch::channel(()).0,
        })
    }
}

/// Read-only embedded snapshot scoped to [`Storage::read`].
pub struct Snapshot(redb::ReadTransaction, Arc<Path>);

impl Snapshot {
    /// Canonical installation root for owners of files outside the database.
    /// The transaction snapshots rows only. File owners handle concurrent writes.
    pub fn data_dir(&self) -> &Path {
        &self.1
    }
}

/// Embedded write transaction scoped to [`Storage::write`].
pub struct WriteTx {
    pub(crate) tx: redb::WriteTransaction,
    pub(crate) appended: bool,
    pub(crate) data: Arc<Path>,
}

impl WriteTx {
    /// Trusted root for checking whether this installation hosts managed files.
    /// File mutations must wait until the transaction has committed.
    pub fn data_dir(&self) -> &Path {
        &self.data
    }
}

impl Store {
    /// Evaluate a prospective database mutation, then roll it back unconditionally.
    /// No events are published. Use only with transaction-local handlers and
    /// recheck the proposed effects in the real publication transaction.
    pub fn preview_write<T>(&self, f: impl FnOnce(&mut WriteTx) -> Result<T>) -> Result<T> {
        let mut writer = WriteTx {
            tx: self.db.begin_write()?,
            appended: false,
            data: self.data.clone(),
        };
        let result = f(&mut writer);
        writer.tx.abort()?;
        result
    }
}

/// A writer that keeps every other writer waiting this long is worth a line in
/// the log. Joins, seats and server reports all need the same writer.
const SLOW_WRITE: Duration = Duration::from_secs(1);

/// Name the writer and tell its own work from the wait for the disk.
fn report_slow(caller: &Location<'_>, work: Duration, commit: Duration) {
    if work + commit >= SLOW_WRITE {
        tracing::warn!(
            caller = %format_args!("{}:{}", caller.file(), caller.line()),
            work_ms = work.as_millis(),
            commit_ms = commit.as_millis(),
            "A write kept the store busy"
        );
    }
}

impl Storage for Store {
    type Reader = Snapshot;
    type Writer = WriteTx;
    type Events = Subscription;

    fn data_dir(&self) -> &Path {
        &self.data
    }

    fn read<T>(&self, f: impl FnOnce(&Snapshot) -> Result<T>) -> Result<T> {
        f(&Snapshot(self.db.begin_read()?, self.data.clone()))
    }

    #[track_caller]
    fn write<T>(&self, f: impl FnOnce(&mut WriteTx) -> Result<T>) -> Result<T> {
        let caller = Location::caller();
        let mut writer = WriteTx {
            tx: self.db.begin_write()?,
            appended: false,
            data: self.data.clone(),
        };
        // The wait for the writer itself is not counted: whoever holds it
        // reports it.
        let started = Instant::now();
        let result = f(&mut writer);
        let work = started.elapsed();
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                writer.tx.abort()?;
                report_slow(caller, work, Duration::ZERO);
                return Err(error);
            }
        };
        let committed = writer.tx.commit();
        report_slow(caller, work, started.elapsed().saturating_sub(work));
        committed?;
        if writer.appended {
            // Notification order can differ from commit order. Only the durable
            // log establishes order, so a coalesced wake-up is sufficient.
            self.commits.send_replace(());
        }
        Ok(value)
    }

    fn migrate<K: ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        steps: &[Migration],
    ) -> Result<()> {
        self.write(|writer| {
            let definition = table.definition()?;
            let mut catalog = writer.tx.open_table(CATALOG)?;
            let target = table.schema_version;
            let (current, revision) = catalog
                .get(table.name)?
                .map_or((target, 0), |row| row.value());
            if current > target {
                return Err(Error::SchemaMismatch {
                    expected: target,
                    actual: current,
                });
            }
            let mut rows = writer.tx.open_table(definition)?;
            if current < target {
                let mut pipeline = Vec::new();
                for from in current..target {
                    let mut matches = steps.iter().filter(|step| step.from == from);
                    let step = matches.next().ok_or(Error::InvalidMigration(from))?;
                    if matches.next().is_some() {
                        return Err(Error::InvalidMigration(from));
                    }
                    pipeline.push(step.transform);
                }
                // Rewrite one row at a time without loading the entire table.
                let mut cursor = rows.lower_bound_mut(Bound::<&[u8]>::Unbounded)?;
                loop {
                    let Some((key, row)) = cursor.remove_next()? else {
                        break;
                    };
                    let (version, bytes) = row.value();
                    let mut value = serde_json::from_slice(bytes)?;
                    for transform in &pipeline {
                        value = transform(value)?;
                    }
                    let bytes = serde_json::to_vec(&value)?;
                    serde_json::from_slice::<V>(&bytes)?;
                    let owned_key = key.value().to_vec();
                    drop((key, row));
                    cursor.insert_before(owned_key.as_slice(), (version, bytes.as_slice()))?;
                }
                cursor.close()?;
            }
            catalog.insert(table.name, (target, revision))?;
            Ok(())
        })
    }

    fn subscribe_from(&self, after: u64) -> Subscription {
        Subscription::new(self.db.clone(), self.commits.subscribe(), after)
    }

    fn blobs(&self) -> &BlobStore {
        &self.blobs
    }
}

impl<K: ?Sized, V> Table<K, V> {
    fn definition(self) -> Result<Rows<'static>> {
        if self.schema_version == 0 || self.name.is_empty() || self.name.starts_with("__atoll.") {
            return Err(Error::InvalidTable);
        }
        Ok(TableDefinition::new(self.name))
    }

    fn check_schema(self, actual: Option<u32>) -> Result<bool> {
        if let Some(actual) = actual
            && actual != self.schema_version
        {
            return Err(Error::SchemaMismatch {
                expected: self.schema_version,
                actual,
            });
        }
        Ok(actual.is_some())
    }
}

fn lookup<V: DeserializeOwned>(
    rows: &impl ReadableTable<&'static [u8], (u64, &'static [u8])>,
    key: &[u8],
) -> Result<Option<Record<V>>> {
    rows.get(key)?
        .map(|row| {
            let (version, bytes) = row.value();
            Ok(Record {
                version,
                value: serde_json::from_slice(bytes)?,
            })
        })
        .transpose()
}

fn visit_rows<K: DeserializeOwned, V: DeserializeOwned>(
    rows: &impl ReadableTable<&'static [u8], (u64, &'static [u8])>,
    mut visit: impl FnMut(K, Record<V>) -> Result<()>,
) -> Result<()> {
    for pair in rows.iter()? {
        let (key, row) = pair?;
        let (version, bytes) = row.value();
        visit(
            serde_json::from_slice(key.value())?,
            Record {
                version,
                value: serde_json::from_slice(bytes)?,
            },
        )?;
    }
    Ok(())
}

/// Pair keys are JSON arrays, so all keys with one first part lie together.
fn visit_group_rows<A: Serialize, B: DeserializeOwned, V: DeserializeOwned>(
    rows: &impl ReadableTable<&'static [u8], (u64, &'static [u8])>,
    first: &A,
    from: Option<&[u8]>,
    mut visit: impl FnMut(B, Record<V>) -> Result<ControlFlow<()>>,
) -> Result<()> {
    let mut prefix = b"[".to_vec();
    serde_json::to_writer(&mut prefix, first)?;
    prefix.push(b',');
    let mut start = prefix.clone();
    start.extend_from_slice(from.unwrap_or_default());
    for pair in rows.range(start.as_slice()..)? {
        let (key, row) = pair?;
        if !key.value().starts_with(&prefix) {
            break;
        }
        let (IgnoredAny, key) = serde_json::from_slice(key.value())?;
        let (version, bytes) = row.value();
        let record = Record {
            version,
            value: serde_json::from_slice(bytes)?,
        };
        if visit(key, record)?.is_break() {
            break;
        }
    }
    Ok(())
}

/// Stop behind the row that reaches the limit, without decoding another one.
fn up_to<B, V>(
    limit: usize,
    mut visit: impl FnMut(B, Record<V>) -> Result<()>,
) -> impl FnMut(B, Record<V>) -> Result<ControlFlow<()>> {
    let mut count = 0;
    move |key, row| {
        visit(key, row)?;
        count += 1;
        Ok(if count < limit {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        })
    }
}

/// A snapshot or a writer, for a check that has to run in either of them.
#[derive(Clone, Copy)]
pub enum View<'a> {
    /// A consistent snapshot. No writer waits for it.
    Snapshot(&'a Snapshot),
    /// The transaction that is about to commit.
    Writer(&'a WriteTx),
}

impl<'a> View<'a> {
    /// The writer, if this is one.
    pub fn writer(&self) -> Option<&'a WriteTx> {
        match self {
            Self::Snapshot(_) => None,
            Self::Writer(tx) => Some(tx),
        }
    }
}

macro_rules! delegate {
    ($view:expr, $tx:ident => $call:expr) => {
        match $view {
            View::Snapshot($tx) => $call,
            View::Writer($tx) => $call,
        }
    };
}

impl ReadTransaction for View<'_> {
    fn is_writer(&self) -> bool {
        delegate!(self, tx => tx.is_writer())
    }

    fn table_state<K: ?Sized, V>(&self, table: Table<K, V>) -> Result<Option<(u64, u64)>> {
        delegate!(self, tx => tx.table_state(table))
    }

    fn visit<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        visit: impl FnMut(K::Owned, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        K::Owned: DeserializeOwned,
    {
        delegate!(self, tx => tx.visit(table, visit))
    }

    fn visit_group_prefix<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        limit: usize,
        visit: impl FnMut(B, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + DeserializeOwned,
        V: DeserializeOwned,
    {
        delegate!(self, tx => tx.visit_group_prefix(table, first, limit, visit))
    }

    fn visit_group_from<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        from: Option<&B>,
        visit: impl FnMut(B, Record<V>) -> Result<ControlFlow<()>>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + Serialize + DeserializeOwned,
        V: DeserializeOwned,
    {
        delegate!(self, tx => tx.visit_group_from(table, first, from, visit))
    }

    fn outbox_tail(&self) -> Result<u64> {
        delegate!(self, tx => tx.outbox_tail())
    }

    fn get<K: Serialize + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        key: &K,
    ) -> Result<Option<Record<V>>> {
        delegate!(self, tx => tx.get(table, key))
    }

    fn schema_version(&self, name: &str) -> Result<Option<u32>> {
        delegate!(self, tx => tx.schema_version(name))
    }
}

impl ReadTransaction for Snapshot {
    fn table_state<K: ?Sized, V>(&self, table: Table<K, V>) -> Result<Option<(u64, u64)>> {
        let catalog = self.0.open_table(CATALOG)?;
        let Some(revision) = catalog.get(table.name)?.map(|row| row.value().1) else {
            return Ok(Some((0, 0)));
        };
        // A write raises the revision. A deletion leaves it, but not the length.
        let length = match self.0.open_table(table.definition()?) {
            Ok(rows) => rows.len()?,
            Err(redb::TableError::TableDoesNotExist(_)) => 0,
            Err(error) => return Err(error.into()),
        };
        Ok(Some((revision, length)))
    }

    fn visit<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        visit: impl FnMut(K::Owned, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        K::Owned: DeserializeOwned,
    {
        let definition = table.definition()?;
        if table.check_schema(self.schema_version(table.name)?)? {
            visit_rows(&self.0.open_table(definition)?, visit)?;
        }
        Ok(())
    }

    fn visit_group_prefix<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        limit: usize,
        visit: impl FnMut(B, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + DeserializeOwned,
        V: DeserializeOwned,
    {
        let definition = table.definition()?;
        if limit > 0 && table.check_schema(self.schema_version(table.name)?)? {
            visit_group_rows(
                &self.0.open_table(definition)?,
                first,
                None,
                up_to(limit, visit),
            )?;
        }
        Ok(())
    }

    fn visit_group_from<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        from: Option<&B>,
        visit: impl FnMut(B, Record<V>) -> Result<ControlFlow<()>>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + Serialize + DeserializeOwned,
        V: DeserializeOwned,
    {
        let definition = table.definition()?;
        if table.check_schema(self.schema_version(table.name)?)? {
            let from = from.map(serde_json::to_vec).transpose()?;
            let rows = self.0.open_table(definition)?;
            visit_group_rows(&rows, first, from.as_deref(), visit)?;
        }
        Ok(())
    }

    fn outbox_tail(&self) -> Result<u64> {
        Ok(self
            .0
            .open_table(outbox::LOG)?
            .last()?
            .map_or(0, |(key, _)| key.value()))
    }

    fn get<K: Serialize + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        key: &K,
    ) -> Result<Option<Record<V>>> {
        let definition = table.definition()?;
        if !table.check_schema(self.schema_version(table.name)?)? {
            return Ok(None);
        }
        lookup(&self.0.open_table(definition)?, &serde_json::to_vec(key)?)
    }

    fn schema_version(&self, name: &str) -> Result<Option<u32>> {
        Ok(self
            .0
            .open_table(CATALOG)?
            .get(name)?
            .map(|row| row.value().0))
    }
}

impl ReadTransaction for WriteTx {
    fn is_writer(&self) -> bool {
        true
    }

    fn visit<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        visit: impl FnMut(K::Owned, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        K::Owned: DeserializeOwned,
    {
        let definition = table.definition()?;
        if table.check_schema(self.schema_version(table.name)?)? {
            visit_rows(&self.tx.open_table(definition)?, visit)?;
        }
        Ok(())
    }

    fn visit_group_prefix<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        limit: usize,
        visit: impl FnMut(B, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + DeserializeOwned,
        V: DeserializeOwned,
    {
        let definition = table.definition()?;
        if limit > 0 && table.check_schema(self.schema_version(table.name)?)? {
            visit_group_rows(
                &self.tx.open_table(definition)?,
                first,
                None,
                up_to(limit, visit),
            )?;
        }
        Ok(())
    }

    fn visit_group_from<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        from: Option<&B>,
        visit: impl FnMut(B, Record<V>) -> Result<ControlFlow<()>>,
    ) -> Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + Serialize + DeserializeOwned,
        V: DeserializeOwned,
    {
        let definition = table.definition()?;
        if table.check_schema(self.schema_version(table.name)?)? {
            let from = from.map(serde_json::to_vec).transpose()?;
            let rows = self.tx.open_table(definition)?;
            visit_group_rows(&rows, first, from.as_deref(), visit)?;
        }
        Ok(())
    }

    fn outbox_tail(&self) -> Result<u64> {
        Ok(self
            .tx
            .open_table(outbox::LOG)?
            .last()?
            .map_or(0, |(key, _)| key.value()))
    }

    fn get<K: Serialize + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        key: &K,
    ) -> Result<Option<Record<V>>> {
        let definition = table.definition()?;
        if !table.check_schema(self.schema_version(table.name)?)? {
            return Ok(None);
        }
        lookup(&self.tx.open_table(definition)?, &serde_json::to_vec(key)?)
    }

    fn schema_version(&self, name: &str) -> Result<Option<u32>> {
        Ok(self
            .tx
            .open_table(CATALOG)?
            .get(name)?
            .map(|row| row.value().0))
    }
}

fn check_version(
    rows: &impl ReadableTable<&'static [u8], (u64, &'static [u8])>,
    key: &[u8],
    expected_version: Option<u64>,
) -> Result<()> {
    if let Some(expected) = expected_version {
        let actual = rows.get(key)?.map_or(0, |row| row.value().0);
        if actual != expected {
            return Err(Error::Conflict { expected, actual });
        }
    }
    Ok(())
}

impl WriteTransaction for WriteTx {
    fn put<K: Serialize + ?Sized, V: Serialize + DeserializeOwned>(
        &mut self,
        table: Table<K, V>,
        key: &K,
        value: &V,
        expected_version: Option<u64>,
    ) -> Result<u64> {
        let definition = table.definition()?;
        let mut catalog = self.tx.open_table(CATALOG)?;
        let metadata = catalog.get(table.name)?.map(|row| row.value());
        table.check_schema(metadata.map(|(schema, _)| schema))?;
        let key = serde_json::to_vec(key)?;
        let mut rows = self.tx.open_table(definition)?;
        check_version(&rows, &key, expected_version)?;
        let revision = metadata
            .map_or(0, |(_, revision)| revision)
            .checked_add(1)
            .ok_or(Error::Exhausted)?;
        // Migrations use JSON Value. Reject out-of-range numbers and values
        // that serialize successfully but cannot be read back (e.g. NaN).
        let bytes = serde_json::to_vec(&serde_json::to_value(value)?)?;
        serde_json::from_slice::<V>(&bytes)?;
        catalog.insert(table.name, (table.schema_version, revision))?;
        rows.insert(key.as_slice(), (revision, bytes.as_slice()))?;
        Ok(revision)
    }

    fn delete<K: Serialize + ?Sized, V>(
        &mut self,
        table: Table<K, V>,
        key: &K,
        expected_version: Option<u64>,
    ) -> Result<bool> {
        let definition = table.definition()?;
        if !table.check_schema(self.schema_version(table.name)?)? {
            return match expected_version {
                None | Some(0) => Ok(false),
                Some(expected) => Err(Error::Conflict {
                    expected,
                    actual: 0,
                }),
            };
        }
        let key = serde_json::to_vec(key)?;
        let mut rows = self.tx.open_table(definition)?;
        check_version(&rows, &key, expected_version)?;
        Ok(rows.remove(key.as_slice())?.is_some())
    }

    fn append(&mut self, topic: &str, payload: impl Serialize) -> Result<u64> {
        let seq = outbox::append(&self.tx, topic, payload)?;
        self.appended = true;
        Ok(seq)
    }
}
