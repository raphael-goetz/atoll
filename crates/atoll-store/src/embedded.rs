use std::{ops::Bound, path::Path, sync::Arc};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::watch;

use crate::{
    BlobStore, Error, Migration, ReadTransaction, Record, Result, Storage, Subscription, Table,
    WriteTransaction, outbox,
};

// Per-table high water marks prevent a deleted and recreated key from accepting
// a stale revision. Neither deletion nor migration rewinds this counter.
const CATALOG: TableDefinition<&str, (u32, u64)> = TableDefinition::new("__atoll.catalog");
type Rows = TableDefinition<'static, &'static [u8], (u64, &'static [u8])>;

/// A cloneable handle to the embedded database and its local blobs.
#[derive(Clone)]
pub struct Store {
    db: Arc<Database>,
    data: Arc<Path>,
    blobs: BlobStore,
    commits: watch::Sender<()>,
}

impl Store {
    /// Open or create `atoll.redb` and `blobs/` under a writable data directory.
    /// The database's exclusive writer lock enforces a single store owner.
    /// The page cache has a 32 MiB budget for the single-machine installation.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let data = path.as_ref();
        std::fs::create_dir_all(data)?;
        // Resolve once so the database, blobs and outbox keys keep the same
        // root even when the host was configured with a relative path.
        let data: Arc<Path> = data.canonicalize()?.into();
        let db = Database::builder()
            .set_cache_size(32 * 1024 * 1024)
            .create(data.join("atoll.redb"))?;
        let tx = db.begin_write()?;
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
pub struct Snapshot(redb::ReadTransaction);

/// Embedded write transaction scoped to [`Storage::write`].
pub struct WriteTx {
    tx: redb::WriteTransaction,
    appended: bool,
}

impl Storage for Store {
    type Reader = Snapshot;
    type Writer = WriteTx;
    type Events = Subscription;

    fn data_dir(&self) -> &Path {
        &self.data
    }

    fn read<T>(&self, f: impl FnOnce(&Snapshot) -> Result<T>) -> Result<T> {
        f(&Snapshot(self.db.begin_read()?))
    }

    fn write<T>(&self, f: impl FnOnce(&mut WriteTx) -> Result<T>) -> Result<T> {
        let mut writer = WriteTx {
            tx: self.db.begin_write()?,
            appended: false,
        };
        let value = match f(&mut writer) {
            Ok(value) => value,
            Err(error) => {
                writer.tx.abort()?;
                return Err(error);
            }
        };
        writer.tx.commit()?;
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
    fn definition(self) -> Result<Rows> {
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

impl ReadTransaction for Snapshot {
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
