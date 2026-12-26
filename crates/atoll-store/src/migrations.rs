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

use std::collections::BTreeMap;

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
    /// The binary with exactly the preceding migration plan can still read
    /// and write the result. Its writes must also work on re-upgrade without
    /// rerunning this migration. Use only for a single step between releases.
    Rollback,
    /// The previous binary cannot read the migrated data. Going back means
    /// restoring the backup taken before the upgrade.
    RequiresRestore,
}

/// One batch of work. Return a non-null cursor for the next batch, or `None`
/// when the migration is complete. A batch must be deterministic for a given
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
    // Only the final batch grants compatibility. A missing declaration (an
    // older record) grants nothing, even when the previous plan was empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollback_to: Option<Vec<String>>,
    // Recorded ahead of its turn to lock out older binaries. The step still
    // runs in order on the next start of a binary that knows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fence: bool,
}

fn matches_plan(ids: &[String], plan: &[StoreMigration]) -> bool {
    ids.iter()
        .map(String::as_str)
        .eq(plan.iter().map(|step| step.id))
}

fn history(
    table: &impl ReadableTable<&'static str, &'static [u8]>,
    plan: &[StoreMigration],
) -> Result<BTreeMap<String, Progress>> {
    let mut recorded = BTreeMap::new();
    for row in table.iter()? {
        let (id, bytes) = row?;
        let progress: Progress = serde_json::from_slice(bytes.value())?;
        if progress.done != progress.cursor.is_none() {
            return Err(Error::Corrupt("inconsistent migration cursor"));
        }
        if progress.fence && plan.iter().any(|step| step.id == id.value()) {
            continue;
        }
        recorded.insert(id.value().to_owned(), progress);
    }

    // Only an exact, completed prefix can be a rollback target. In
    // particular, never run new batches from a different branch on top.
    let mut complete = true;
    for (index, step) in plan.iter().enumerate() {
        if let Some(progress) = recorded.get(step.id) {
            if !complete
                || progress.reversibility != step.reversibility
                || progress.rollback_to.as_ref().is_some_and(|ids| {
                    !progress.done
                        || step.reversibility != Reversibility::Rollback
                        || !matches_plan(ids, &plan[..index])
                })
            {
                return Err(Error::Corrupt("inconsistent migration history"));
            }
            complete = progress.done;
        } else {
            complete = false;
        }
    }
    for (id, progress) in &recorded {
        if plan.iter().any(|step| step.id == id) {
            continue;
        }
        if !complete
            || recorded.len() != plan.len() + 1
            || !progress.done
            || progress.reversibility != Reversibility::Rollback
            || !progress
                .rollback_to
                .as_ref()
                .is_some_and(|ids| matches_plan(ids, plan))
        {
            return Err(Error::UnknownMigration(id.clone()));
        }
    }
    Ok(recorded)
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
    /// Report each declared migration. Refuse an unknown migration unless
    /// its final batch explicitly allowed this binary's complete plan.
    pub fn migration_status(&self, plan: &[StoreMigration]) -> Result<Vec<MigrationState>> {
        for (index, step) in plan.iter().enumerate() {
            if step.id.is_empty() || plan[..index].iter().any(|prev| prev.id == step.id) {
                return Err(Error::Corrupt("invalid migration identifier"));
            }
        }
        let tx = self.db.begin_read()?;
        let recorded = match tx.open_table(PROGRESS) {
            Ok(table) => history(&table, plan)?,
            Err(redb::TableError::TableDoesNotExist(_)) => BTreeMap::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(plan
            .iter()
            .map(|step| {
                let progress = recorded.get(step.id);
                MigrationState {
                    id: step.id.into(),
                    reversibility: step.reversibility,
                    done: progress.is_some_and(|p| p.done),
                    interrupted: progress.is_some_and(|p| !p.done),
                }
            })
            .collect())
    }

    /// Run every unfinished migration to completion, resuming an interrupted
    /// one from its committed cursor. Returns the identifiers that ran.
    pub fn run_migrations(&self, plan: &[StoreMigration]) -> Result<Vec<&'static str>> {
        let mut ran = Vec::new();
        for (index, state) in self.migration_status(plan)?.iter().enumerate() {
            if state.done {
                continue;
            }
            while !self.migration_batch(plan, index)? {}
            ran.push(plan[index].id);
        }
        Ok(ran)
    }

    /// Refuse binaries that do not know this step, before the steps ahead of
    /// it have run. A restored snapshot can predate several migrations.
    pub(crate) fn fence_migration(&self, step: &StoreMigration) -> Result<()> {
        self.write(|writer| {
            let mut table = writer.tx.open_table(PROGRESS)?;
            if table.get(step.id)?.is_none() {
                let progress = Progress {
                    done: true,
                    cursor: None,
                    reversibility: step.reversibility,
                    rollback_to: None,
                    fence: true,
                };
                table.insert(step.id, serde_json::to_vec(&progress)?.as_slice())?;
            }
            Ok(())
        })
    }

    fn migration_batch(&self, plan: &[StoreMigration], index: usize) -> Result<bool> {
        let step = &plan[index];
        self.write(|writer| {
            // Another caller can have committed since migration_status.
            let previous = history(&writer.tx.open_table(PROGRESS)?, plan)?.remove(step.id);
            if previous.as_ref().is_some_and(|p| p.done) {
                return Ok(true);
            }
            let cursor = (step.batch)(writer, previous.and_then(|p| p.cursor))?;
            // JSON cannot distinguish Some(Null) from None on the next open.
            if cursor == Some(Value::Null) {
                return Err(Error::Corrupt("migration returned a null cursor"));
            }
            let done = cursor.is_none();
            let progress = Progress {
                done,
                cursor,
                reversibility: step.reversibility,
                rollback_to: (done && step.reversibility == Reversibility::Rollback)
                    .then(|| plan[..index].iter().map(|s| s.id.to_owned()).collect()),
                fence: false,
            };
            let bytes = serde_json::to_vec(&progress)?;
            writer
                .tx
                .open_table(PROGRESS)?
                .insert(step.id, bytes.as_slice())?;
            Ok(done)
        })
    }
}
