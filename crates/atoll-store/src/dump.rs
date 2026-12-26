//! Logical store snapshots for backups and offline restore.
//!
//! A dump is one JSON object per line, written from a single read
//! transaction, so writers keep committing while it runs. It carries the
//! table catalog with its revision high water marks, every row with its
//! revision, and the outbox. Importing it into an empty directory produces a
//! database whose records, revisions and event sequences match the source.

mod required;

use std::{
    io::{BufRead, Write},
    path::Path,
};

use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::{
    Error, Result, Storage, Store, backup::BackupError, embedded, migrations::PROGRESS, outbox,
};
pub(crate) use required::Required;

const KIND: &str = "atoll.store.dump";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    Header {
        kind: String,
        format: u64,
    },
    Table {
        name: String,
        schema: u32,
        revision: u64,
    },
    Row {
        table: String,
        key: String,
        version: u64,
        value: String,
    },
    Event {
        seq: u64,
        topic: String,
        payload: String,
    },
    Migration {
        id: String,
        progress: String,
    },
    End {
        tables: u64,
        rows: u64,
        events: u64,
    },
}

/// Counts written to or read from a dump.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpSummary {
    /// Catalogued tables.
    pub tables: u64,
    /// Rows across all tables.
    pub rows: u64,
    /// Outbox events.
    pub events: u64,
}

fn text(bytes: &[u8]) -> Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| Error::Corrupt("non-UTF-8 record"))
}

fn write_line(out: &mut impl Write, line: &Line) -> Result<()> {
    serde_json::to_writer(&mut *out, line)?;
    out.write_all(b"\n")?;
    Ok(())
}

impl Store {
    /// Write a consistent logical snapshot without blocking writers.
    pub fn export_snapshot(&self, out: impl Write) -> Result<DumpSummary> {
        self.dump(out, None)
    }

    /// Gather file references and erasure progress in the exact transaction
    /// that writes the backup. A second read could see different pins.
    pub(crate) fn backup_snapshot(
        &self,
        out: impl Write,
    ) -> std::result::Result<(DumpSummary, Required), BackupError> {
        let mut required = Required::default();
        let summary = self.dump(out, Some(&mut required))?;
        required.expand(self.data_dir())?;
        Ok((summary, required))
    }

    fn dump(
        &self,
        mut out: impl Write,
        mut required: Option<&mut Required>,
    ) -> Result<DumpSummary> {
        let tx = self.db.begin_read()?;
        let mut summary = DumpSummary::default();
        write_line(
            &mut out,
            &Line::Header {
                kind: KIND.into(),
                format: embedded::FORMAT,
            },
        )?;
        let catalog = tx.open_table(embedded::CATALOG)?;
        for entry in catalog.iter()? {
            let (name, value) = entry?;
            let name = name.value().to_owned();
            let (schema, revision) = value.value();
            if name == "privacy.backup_expiry"
                && let Some(required) = required.as_deref_mut()
            {
                required.erasure_revision = revision;
            }
            write_line(
                &mut out,
                &Line::Table {
                    name: name.clone(),
                    schema,
                    revision,
                },
            )?;
            summary.tables += 1;
            // Keep the table's revision fence, but omit temporary handles
            // together with blobs/uploads. Ordinary logical dumps stay exact.
            if required.is_some() && name == "uploads.files" {
                continue;
            }
            let definition: embedded::Rows = TableDefinition::new(&name);
            let rows = match tx.open_table(definition) {
                Ok(rows) => rows,
                // A catalogued table that was never materialized holds no rows.
                Err(redb::TableError::TableDoesNotExist(_)) => continue,
                Err(error) => return Err(error.into()),
            };
            for row in rows.iter()? {
                let (key, row) = row?;
                let (version, bytes) = row.value();
                let mut value = text(bytes)?;
                if let Some(required) = required.as_deref_mut() {
                    if name == "privacy.world_erasure" {
                        // Read the matching decision in this same transaction.
                        // A handoff can finish while the checkpoint is copied.
                        let expiry: embedded::Rows = TableDefinition::new("privacy.backup_expiry");
                        let receipts = tx.open_table(expiry)?;
                        let receipt = receipts
                            .get(key.value())?
                            .ok_or(Error::Corrupt("world erasure has no backup deadline"))?;
                        let (version, body) = receipt.value();
                        let job = serde_json::from_slice(key.value())?;
                        required
                            .pending_world
                            .insert(job, serde_json::from_slice(body)?);
                        // Catalog order puts backup_expiry before world_erasure.
                        // This copy is clean only through the preceding decision.
                        required.erasure_revision =
                            required.erasure_revision.min(version.saturating_sub(1));
                    }
                    required.row(&name, schema, bytes)?;
                    let Some(filtered) = crate::backup::generation_row(&name, value)? else {
                        continue;
                    };
                    value = filtered;
                }
                write_line(
                    &mut out,
                    &Line::Row {
                        table: name.clone(),
                        key: text(key.value())?,
                        version,
                        value,
                    },
                )?;
                summary.rows += 1;
            }
        }
        for event in tx.open_table(outbox::LOG)?.iter()? {
            let (seq, value) = event?;
            let (topic, payload) = value.value();
            write_line(
                &mut out,
                &Line::Event {
                    seq: seq.value(),
                    topic: topic.to_owned(),
                    payload: text(payload)?,
                },
            )?;
            summary.events += 1;
        }
        match tx.open_table(PROGRESS) {
            Ok(table) => {
                for row in table.iter()? {
                    let (id, progress) = row?;
                    write_line(
                        &mut out,
                        &Line::Migration {
                            id: id.value().to_owned(),
                            progress: text(progress.value())?,
                        },
                    )?;
                }
            }
            Err(redb::TableError::TableDoesNotExist(_)) => {}
            Err(error) => return Err(error.into()),
        }
        write_line(
            &mut out,
            &Line::End {
                tables: summary.tables,
                rows: summary.rows,
                events: summary.events,
            },
        )?;
        out.flush()?;
        Ok(summary)
    }

    /// Create a store in `data`, which must not hold a database yet, from a
    /// dump. Everything commits in one transaction, so an interrupted import
    /// leaves no partially populated store behind it.
    pub fn import_snapshot(
        data: impl AsRef<Path>,
        input: impl BufRead,
    ) -> Result<(Self, DumpSummary)> {
        let data = data.as_ref();
        // Reserve the name before opening redb, which initializes an empty
        // file in place. The database is private from its first byte.
        std::fs::create_dir_all(data)?;
        let mut options = std::fs::File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options
            .write(true)
            .create_new(true)
            .open(data.join(embedded::DATABASE))
        {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::Corrupt("the target already holds a database"));
            }
            Err(error) => return Err(error.into()),
        }
        let store = Self::open(data)?;
        let mut summary = DumpSummary::default();
        let mut ended = None;
        let tx = store.db.begin_write()?;
        {
            let mut catalog = tx.open_table(embedded::CATALOG)?;
            let mut log = tx.open_table(outbox::LOG)?;
            let mut lines = input.lines();
            match lines.next().transpose()?.map(|l| serde_json::from_str(&l)) {
                Some(Ok(Line::Header { kind, format })) if kind == KIND => {
                    if format > embedded::FORMAT {
                        return Err(Error::NewerStore {
                            found: format,
                            supported: embedded::FORMAT,
                        });
                    }
                }
                _ => return Err(Error::Corrupt("missing dump header")),
            }
            for line in lines {
                let line = line?;
                if ended.is_some() {
                    return Err(Error::Corrupt("data after the dump trailer"));
                }
                match serde_json::from_str(&line)? {
                    Line::Header { .. } => return Err(Error::Corrupt("repeated dump header")),
                    Line::Table {
                        name,
                        schema,
                        revision,
                    } => {
                        if name.starts_with("__atoll.") || name.is_empty() {
                            return Err(Error::Corrupt("reserved table name in dump"));
                        }
                        catalog.insert(name.as_str(), (schema, revision))?;
                        let definition: embedded::Rows = TableDefinition::new(&name);
                        tx.open_table(definition)?;
                        summary.tables += 1;
                    }
                    Line::Row {
                        table,
                        key,
                        version,
                        value,
                    } => {
                        if catalog.get(table.as_str())?.is_none() {
                            return Err(Error::Corrupt("row for an uncatalogued table"));
                        }
                        let definition: embedded::Rows = TableDefinition::new(&table);
                        tx.open_table(definition)?
                            .insert(key.as_bytes(), (version, value.as_bytes()))?;
                        summary.rows += 1;
                    }
                    Line::Event {
                        seq,
                        topic,
                        payload,
                    } => {
                        log.insert(seq, (topic.as_str(), payload.as_bytes()))?;
                        summary.events += 1;
                    }
                    Line::Migration { id, progress } => {
                        tx.open_table(PROGRESS)?
                            .insert(id.as_str(), progress.as_bytes())?;
                    }
                    Line::End {
                        tables,
                        rows,
                        events,
                    } => {
                        ended = Some(DumpSummary {
                            tables,
                            rows,
                            events,
                        })
                    }
                }
            }
        }
        if ended != Some(summary) {
            // Dropping the transaction aborts it; the empty database stays.
            return Err(Error::Corrupt("truncated store dump"));
        }
        tx.commit()?;
        Ok((store, summary))
    }
}
