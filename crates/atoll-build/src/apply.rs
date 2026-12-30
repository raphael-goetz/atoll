//! Runs an edit: journal, write, save, close, commit, in this order and one
//! batch at a time. The world is behind [`Target`], so the tests stop the
//! same code at every step that the engine runs.
//!
//! Everything here blocks. Call it from a blocking worker. A world runs one
//! edit at a time; the caller holds a lock for that.

use std::{
    collections::HashSet,
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

use atoll_store::edits::{EditKind, EditState};
use serde_json::{Value, json};

use crate::{
    Error, Result,
    edit::{
        self, Batch, Changes, Conflict, Inverse, Omitted, PhysicsPolicy, Prepared, Revision, View,
        batches,
    },
    journal::{Intent, Journal},
};

/// On whose authority a batch is written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Authority {
    /// The builder's. Checked again in the tick of every slice.
    Builder,
    /// The host's, to take back an edit that did not finish. The builder may
    /// have lost the permission in the meantime.
    Recovery,
}

/// A world that edits are written to. The caller owns the writer lease for as
/// long as this exists.
pub trait Target: View {
    /// Whether the builder may change every place in here. Asked before the
    /// first write.
    fn permits(&self, changes: &Changes) -> bool;

    /// Make these chunks readable and writable. It may release others.
    /// Saved displays in them become readable too. A builder's hold stops
    /// when the edit is cancelled, a recovery's never does.
    fn hold(&mut self, chunks: &[[i32; 2]], authority: Authority) -> Result<()>;

    /// Write a batch, over as many ticks as it needs. Each block and
    /// display is written only if it still has its old content; the others
    /// are returned. Report each attempted slice to `writes` before a
    /// checkpoint, including when a later slice fails or is cancelled.
    fn write(
        &mut self,
        changes: &Changes,
        physics: PhysicsPolicy,
        authority: Authority,
        writes: Option<std::sync::Arc<crate::journal::BatchWrites>>,
    ) -> Result<Vec<Conflict>>;

    /// Save every block written so far, then run the step in the same tick,
    /// before anything else can change or copy the world.
    fn save_then(
        &mut self,
        step: Box<dyn FnOnce() -> io::Result<()> + Send + 'static>,
    ) -> Result<()>;
}

/// The in-game command's success record, with its history number, number
/// changed and number left alone. API runs already have a durable receipt.
type Audit = Box<dyn FnOnce(Option<u64>, u64, u64) -> Result<()> + Send>;

/// Shared between a running edit and whoever watches it.
#[derive(Default)]
pub struct Progress {
    total: AtomicU64,
    done: AtomicU64,
    cancelled: AtomicBool,
    audit: Mutex<Option<Audit>>,
}

impl std::fmt::Debug for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress")
            .field("changes", &self.get())
            .field("cancelled", &self.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl Progress {
    /// Install before the command can start, including a confirmed command.
    pub(crate) fn audit(
        &self,
        record: impl FnOnce(Option<u64>, u64, u64) -> Result<()> + Send + 'static,
    ) {
        *self.audit.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(record));
    }

    /// Changes written so far and in total.
    pub fn get(&self) -> (u64, u64) {
        (self.done.load(Relaxed), self.total.load(Relaxed))
    }

    /// Stop at the next opportunity and restore the world. Has no effect once
    /// the last batch is written.
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    /// Whether somebody asked to stop.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    /// Count written changes. For targets that report within a batch.
    pub fn advance(&self, by: u64) {
        self.done.fetch_add(by, Relaxed);
    }
}

/// A finished edit.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// Number in the history, for undo. `None` if nothing had to change.
    pub number: Option<u64>,
    /// State of the world afterwards.
    pub revision: Revision,
    /// Blocks and displays the edit changed.
    pub changed: u64,
    /// What it left alone, because somebody changed it in the meantime or
    /// because it cannot be written.
    pub conflicts: Vec<Conflict>,
    /// What earlier repairs left alone, not this edit. Since the last outcome
    /// in this world, an unfinished edit was taken back, and these places had
    /// changed meanwhile.
    pub repaired: Vec<Conflict>,
    /// What a pasted clipboard lacked of its source.
    pub omitted: Omitted,
    /// Chunks with changes, for preview generation.
    pub chunks: Vec<[i32; 2]>,
}

/// An unfinished edit that was taken back while its world was loaded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recovered {
    /// Number the edit had.
    pub number: u64,
    /// Blocks and displays restored.
    pub restored: u64,
    /// Places that hold something the edit never wrote. Left alone.
    pub conflicts: Vec<Conflict>,
}

/// Apply a prepared edit. After an error the world is as it was before, with
/// three exceptions: [`Error::RolledBack`] lists what stayed different,
/// [`Error::Unrecorded`] means that the edit is complete but cannot be undone,
/// and after [`Error::Recovery`] a part of it may still be there. Then
/// [`recover`] has to succeed before anything else is written.
pub fn apply(
    journal: &Journal,
    target: &mut impl Target,
    actor: &str,
    prepared: Prepared,
    progress: &Progress,
) -> Result<Outcome> {
    if journal.revision()? != prepared.base {
        return Err(edit::EditError::Stale.into());
    }
    let preview = &prepared.preview;
    let plan = json!({
        "min": preview.area.min(),
        "max": preview.area.max(),
        "blocks": preview.blocks,
        "displays": preview.displays,
        "quiet": prepared.physics == PhysicsPolicy::Quiet,
    });
    let (left, omitted) = (preview.left.clone(), preview.omitted.clone());
    let intent = Intent {
        actor,
        kind: EditKind::Edit,
        plan,
    };
    let mut outcome = run(
        journal,
        target,
        intent,
        prepared.changes,
        prepared.physics,
        progress,
        Exclusions {
            reported: left.len(),
            history: Vec::new(),
        },
    )?;
    outcome.conflicts.splice(0..0, left);
    outcome.omitted = omitted;
    Ok(outcome)
}

/// Take back one of the builder's own edits. Blocks somebody changed since
/// stay and are listed in the outcome.
pub fn undo(
    journal: &Journal,
    target: &mut impl Target,
    actor: &str,
    number: u64,
    progress: &Progress,
) -> Result<Outcome> {
    reverse(journal, target, actor, number, EditState::Done, progress)
}

/// Repeat an edit that was undone, under the same rule.
pub fn redo(
    journal: &Journal,
    target: &mut impl Target,
    actor: &str,
    number: u64,
    progress: &Progress,
) -> Result<Outcome> {
    reverse(journal, target, actor, number, EditState::Undone, progress)
}

type Invert =
    fn(&dyn View, Changes, &HashSet<Conflict>) -> std::result::Result<Inverse, edit::EditError>;

fn reverse(
    journal: &Journal,
    target: &mut impl Target,
    actor: &str,
    number: u64,
    from: EditState,
    progress: &Progress,
) -> Result<Outcome> {
    let (row, batches, skipped) = journal.load(number)?;
    // Another builder's edit looks the same as none at all.
    if row.actor != actor || row.state != from || row.kind != EditKind::Edit {
        return Err(Error::NoSuchEdit);
    }
    let (kind, inverse): (EditKind, Invert) = if from == EditState::Done {
        (EditKind::Undo(number), edit::undo)
    } else {
        (EditKind::Redo(number), edit::redo)
    };
    let mut changes = Changes::default();
    for batch in batches {
        changes.blocks.extend(batch.changes.blocks);
        changes.displays.extend(batch.changes.displays);
    }
    target.hold(&chunks(&changes), Authority::Builder)?;
    let Inverse { changes, conflicts } = inverse(
        &*target as &dyn View,
        changes,
        &skipped.iter().copied().collect(),
    )?;
    let mut excluded = skipped;
    excluded.extend_from_slice(&conflicts);
    let intent = Intent {
        actor,
        kind,
        plan: Value::Null,
    };
    // Neighbors were not part of the edit, so they are not part of its undo.
    let quiet = PhysicsPolicy::Quiet;
    let mut outcome = run(
        journal,
        target,
        intent,
        changes,
        quiet,
        progress,
        Exclusions {
            reported: conflicts.len(),
            history: excluded,
        },
    )?;
    outcome.number = Some(number);
    outcome.conflicts.splice(0..0, conflicts);
    Ok(outcome)
}

struct Exclusions {
    /// Conflicts found while planning this step, for its audit record.
    reported: usize,
    /// Positions from the original batches that all later steps must skip.
    history: Vec<Conflict>,
}

fn run(
    journal: &Journal,
    target: &mut impl Target,
    intent: Intent<'_>,
    changes: Changes,
    physics: PhysicsPolicy,
    progress: &Progress,
    mut excluded: Exclusions,
) -> Result<Outcome> {
    // Also for an undo: the regions may have changed since the edit.
    if !target.permits(&changes) {
        return Err(edit::EditError::Forbidden.into());
    }
    let total = (changes.blocks.len() + changes.displays.len()) as u64;
    progress.total.store(total, Relaxed);
    if progress.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let audit = progress
        .audit
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let original = match intent.kind {
        EditKind::Edit => None,
        EditKind::Undo(number) | EditKind::Redo(number) => Some(number),
    };
    if changes.is_empty() {
        if let Some(record) = audit {
            record(original, 0, excluded.reported as u64)?;
        }
        return Ok(Outcome {
            number: None,
            revision: journal.revision()?,
            changed: 0,
            conflicts: Vec::new(),
            repaired: Vec::new(),
            chunks: Vec::new(),
            omitted: Omitted::default(),
        });
    }
    let touched = chunks(&changes);
    let batches = batches(changes);
    let entry = journal.begin(intent, batches.len() as u32)?;
    let mut skipped = Vec::new();
    let written = write(
        journal,
        target,
        &entry,
        &batches,
        physics,
        progress,
        &mut skipped,
    )
    .and_then(|()| {
        if excluded.history.is_empty() {
            journal.record_skipped(&entry, &skipped)?;
        } else {
            excluded.history.extend_from_slice(&skipped);
            journal.record_skipped(&entry, &excluded.history)?;
        }
        let close = journal.close();
        let Some(record) = audit else {
            return target.save_then(Box::new(close));
        };
        let number = original.or(Some(entry.number()));
        let changed = total.saturating_sub(skipped.len() as u64);
        let left = (excluded.reported + skipped.len()) as u64;
        // Save first, then audit while rollback is still possible. The
        // engine reports checkpoint failures as text, so retain the cause.
        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        let result = target.save_then(Box::new(move || {
            record(number, changed, left).map_err(|error| {
                flag.store(true, Relaxed);
                io::Error::other(error)
            })?;
            close()
        }));
        if failed.load(Relaxed) {
            Err(Error::Audit)
        } else {
            result
        }
    });
    drop(batches);
    if let Err(error) = written {
        // The journal in the world, not this function's memory, says what may
        // have happened. If its folder is gone, the edit was saved and closed
        // before the failure, and it counts as done.
        if !matches!(journal.unfinished(), Ok(None)) {
            // On failure the folder is still there for the next attempt.
            let recovered = recover(journal, target).map_err(|rollback| {
                tracing::error!(
                    edit = entry.number(),
                    cause = %error,
                    %rollback,
                    "an edit stopped and could not be taken back"
                );
                Error::Recovery
            })?;
            return Err(match recovered {
                Some(Recovered { conflicts, .. }) if !conflicts.is_empty() => Error::RolledBack {
                    cause: Box::new(error),
                    conflicts,
                },
                _ => error,
            });
        }
    }
    // The edit is closed: it stays, whatever happens to the index now.
    let revision = journal.commit(&entry, &[])?;
    Ok(Outcome {
        number: Some(entry.number()),
        revision,
        changed: total.saturating_sub(skipped.len() as u64),
        conflicts: skipped,
        repaired: Vec::new(),
        chunks: touched,
        omitted: Omitted::default(),
    })
}

fn write(
    journal: &Journal,
    target: &mut impl Target,
    entry: &crate::journal::Entry,
    batches: &[Batch],
    physics: PhysicsPolicy,
    progress: &Progress,
    skipped: &mut Vec<Conflict>,
) -> Result<()> {
    for batch in batches {
        if progress.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let writes = journal.record(entry, batch)?;
        let result = target.write(
            &batch.changes,
            physics,
            Authority::Builder,
            Some(writes.clone()),
        );
        writes.sync()?;
        skipped.extend(result?);
    }
    Ok(())
}

/// If the world holds a part of an edit, restore what was there before. Call
/// it after an edit that failed, before the next step, and when a world is
/// loaded. Repeating it is safe: it compares every block first.
pub fn recover(journal: &Journal, target: &mut impl Target) -> Result<Option<Recovered>> {
    let Some(unfinished) = journal.unfinished()? else {
        journal.settle()?;
        return Ok(None);
    };
    // First, so that a crash after the folder was closed cannot pass the edit
    // off as complete.
    journal.abandon(unfinished.number())?;
    let mut recovered = Recovered {
        number: unfinished.number(),
        restored: 0,
        conflicts: Vec::new(),
    };
    for number in (0..unfinished.batches()).rev() {
        let (batch, skipped) = journal.batch(number)?;
        recovered.conflicts.extend(skipped);
        let changes = batch.changes;
        target.hold(&chunks(&changes), Authority::Recovery)?;
        let Inverse { changes, conflicts } = edit::rollback(&*target as &dyn View, changes)?;
        recovered.restored += (changes.blocks.len() + changes.displays.len()) as u64;
        recovered.conflicts.extend(conflicts);
        let missed = target.write(&changes, PhysicsPolicy::Quiet, Authority::Recovery, None)?;
        recovered.restored -= missed.len() as u64;
        recovered.conflicts.extend(missed);
    }
    target.save_then(Box::new(journal.close()))?;
    journal.rolled_back(&unfinished)?;
    Ok(Some(recovered))
}

/// Chunks that hold any of the changes, in a fixed order.
fn chunks(changes: &Changes) -> Vec<[i32; 2]> {
    let blocks = changes.blocks.iter().map(|c| [c.pos[0], c.pos[2]]);
    let displays = changes.displays.iter().map(|change| {
        let [x, _, z] = change.display().position;
        [x.floor() as i32, z.floor() as i32]
    });
    let mut all: Vec<_> = blocks
        .chain(displays)
        .map(|column| column.map(|n| n >> 4))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

#[cfg(test)]
mod tests;
