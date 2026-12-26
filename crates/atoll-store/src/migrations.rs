//! Store-wide upgrades that may span many transactions.
//!
//! [`Storage::migrate`](crate::Storage::migrate) upgrades one table in one
//! transaction. A [`StoreMigration`] covers changes that touch several tables
//! or too many rows for one transaction. It runs in batches; each batch
//! commits together with its progress cursor, so a crash or error between
//! batches resumes at the next batch and a failure inside a batch rolls that
//! batch back. Migrations run in declaration order and each runs once.
//!
//! Every migration declares its [`Reversibility`]. The upgrade guide tells
//! operators to take a verified backup first; a migration that
//! [requires restore](Reversibility::RequiresRestore) can only be undone by
//! restoring that backup with the previous binary.

use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result, Storage, Store, WriteTx};

pub(crate) const PROGRESS: TableDefinition<&str, &[u8]> =
    TableDefinition::new("__atoll.migrations");

/// How an operator returns to the previous binary after this migration ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reversibility {
    /// The previous binary still reads the migrated data, so stopping the new
    /// binary and starting the old one is enough.
    Rollback,
    /// The previous binary cannot read the migrated data. Going back means
    /// restoring the backup taken before the upgrade.
    RequiresRestore,
}

/// One batch of work. Return the cursor for the next batch, or `None` when
/// the migration is complete. A batch must be deterministic for a given
/// cursor and stay small enough for one transaction.
pub type Batch = fn(&mut WriteTx, Option<Value>) -> Result<Option<Value>>;

/// A named, ordered store upgrade.
#[derive(Clone, Copy)]
pub struct StoreMigration {
    /// Stable identifier, recorded in the store once the migration finishes.
    pub id: &'static str,
    /// One line for the upgrade report.
    pub summary: &'static str,
    /// The declared path back to the previous binary.
    pub reversibility: Reversibility,
    /// The batch function.
    pub batch: Batch,
}

#[derive(Serialize, Deserialize)]
struct Progress {
    done: bool,
    cursor: Option<Value>,
    reversibility: Reversibility,
}

/// State of one declared migration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MigrationState {
    /// Migration identifier.
    pub id: String,
    /// Declared path back.
    pub reversibility: Reversibility,
    /// Whether all batches committed.
    pub done: bool,
    /// Whether a previous run stopped part way and will resume.
    pub interrupted: bool,
}

impl Store {
    /// Report each declared migration, refusing a store that records a
    /// migration this binary does not declare.
    pub fn migration_status(&self, plan: &[StoreMigration]) -> Result<Vec<MigrationState>> {
        let tx = self.db.begin_read()?;
        let recorded = match tx.open_table(PROGRESS) {
            Ok(table) => {
                let mut rows = Vec::new();
                for row in table.iter()? {
                    let (id, bytes) = row?;
                    let progress: Progress = serde_json::from_slice(bytes.value())?;
                    rows.push((id.value().to_owned(), progress));
                }
                rows
            }
            Err(redb::TableError::TableDoesNotExist(_)) => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        if let Some((id, _)) = recorded
            .iter()
            .find(|(id, _)| !plan.iter().any(|step| step.id == id))
        {
            return Err(Error::UnknownMigration(id.clone()));
        }
        Ok(plan
            .iter()
            .map(|step| {
                let progress = recorded.iter().find(|(id, _)| id == step.id);
                MigrationState {
                    id: step.id.into(),
                    reversibility: step.reversibility,
                    done: progress.is_some_and(|(_, p)| p.done),
                    interrupted: progress.is_some_and(|(_, p)| !p.done),
                }
            })
            .collect())
    }

    /// Run every unfinished migration to completion, resuming an interrupted
    /// one from its committed cursor. Returns the identifiers that ran.
    pub fn run_migrations(&self, plan: &[StoreMigration]) -> Result<Vec<&'static str>> {
        let mut ran = Vec::new();
        for (step, state) in plan.iter().zip(self.migration_status(plan)?) {
            if state.done {
                continue;
            }
            loop {
                let finished = self.migration_batch(step)?;
                if finished {
                    break;
                }
            }
            ran.push(step.id);
        }
        Ok(ran)
    }

    fn migration_batch(&self, step: &StoreMigration) -> Result<bool> {
        let mut writer = WriteTx {
            tx: self.db.begin_write()?,
            appended: false,
            erasure: None,
            data: self.data_dir().into(),
        };
        let cursor = {
            let table = writer.tx.open_table(PROGRESS)?;
            let row = table.get(step.id)?;
            match row {
                Some(row) => serde_json::from_slice::<Progress>(row.value())?.cursor,
                None => None,
            }
        };
        let next = match (step.batch)(&mut writer, cursor) {
            Ok(next) => next,
            Err(error) => {
                writer.tx.abort()?;
                return Err(error);
            }
        };
        let progress = Progress {
            done: next.is_none(),
            cursor: next,
            reversibility: step.reversibility,
        };
        let bytes = serde_json::to_vec(&progress)?;
        writer
            .tx
            .open_table(PROGRESS)?
            .insert(step.id, bytes.as_slice())?;
        writer.tx.commit()?;
        if writer.appended {
            self.commits.send_replace(());
        }
        Ok(progress.done)
    }
}
