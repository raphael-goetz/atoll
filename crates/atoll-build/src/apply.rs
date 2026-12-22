//! Runs an edit: journal, write, save, close, commit, in this order and one
//! batch at a time. The world is behind [`Target`], so the tests stop the
//! same code at every step that the engine runs.
//!
//! Everything here blocks. Call it from a blocking worker. A world runs one
//! edit at a time; the caller holds a lock for that.

use std::{
    collections::HashSet,
    io,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

use atoll_store::edits::{EditKind, EditState};
use serde_json::{Value, json};

use crate::{
    Error, Result,
    edit::{
        self, Batch, Changes, Conflict, Inverse, PhysicsPolicy, Pos, Prepared, Revision, View,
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
    /// Make these chunks readable and writable. It may release others.
    fn hold(&mut self, chunks: &[[i32; 2]]) -> Result<()>;

    /// Write a batch, over as many ticks as it needs. Each position is
    /// written only if it still has its old content; the others are returned.
    fn write(
        &mut self,
        changes: &Changes,
        physics: PhysicsPolicy,
        authority: Authority,
    ) -> Result<Vec<Pos>>;

    /// Save every block written so far, then run the step in the same tick,
    /// before anything else can change or copy the world.
    fn save_then(
        &mut self,
        step: Box<dyn FnOnce() -> io::Result<()> + Send + 'static>,
    ) -> Result<()>;
}

/// Shared between a running edit and whoever watches it.
#[derive(Debug, Default)]
pub struct Progress {
    total: AtomicU64,
    done: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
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
    /// What it left alone, because somebody changed it in the meantime.
    pub conflicts: Vec<Conflict>,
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
    /// Positions that hold something the edit never wrote. Left alone.
    pub conflicts: Vec<Conflict>,
}

/// Apply a prepared edit. On any error the world is as it was before, except
/// for [`Error::Recovery`]: then the next load takes the edit back.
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
    let intent = Intent {
        actor,
        kind: EditKind::Edit,
        plan,
    };
    run(
        journal,
        target,
        intent,
        prepared.changes,
        prepared.physics,
        progress,
    )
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
    fn(&dyn View, Changes, &HashSet<Pos>) -> std::result::Result<Inverse, edit::EditError>;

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
    target.hold(&chunks(&changes))?;
    let skipped: HashSet<_> = skipped.into_iter().collect();
    let Inverse { changes, conflicts } = inverse(&*target as &dyn View, changes, &skipped)?;
    let intent = Intent {
        actor,
        kind,
        plan: Value::Null,
    };
    // Neighbors were not part of the edit, so they are not part of its undo.
    let quiet = PhysicsPolicy::Quiet;
    let mut outcome = run(journal, target, intent, changes, quiet, progress)?;
    outcome.number = Some(number);
    outcome.conflicts.splice(0..0, conflicts);
    Ok(outcome)
}

fn run(
    journal: &Journal,
    target: &mut impl Target,
    intent: Intent<'_>,
    changes: Changes,
    physics: PhysicsPolicy,
    progress: &Progress,
) -> Result<Outcome> {
    let total = (changes.blocks.len() + changes.displays.len()) as u64;
    progress.total.store(total, Relaxed);
    if progress.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if changes.is_empty() {
        return Ok(Outcome {
            number: None,
            revision: journal.revision()?,
            changed: 0,
            conflicts: Vec::new(),
            chunks: Vec::new(),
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
    );
    drop(batches);
    if let Err(error) = written {
        // The journal in the world, not this function's memory, says what may
        // have happened. If its folder is gone, the edit was saved and closed
        // before the failure, and it counts as done.
        if !matches!(journal.unfinished(), Ok(None)) {
            journal
                .abandon(entry.number())
                .and_then(|()| recover(journal, target))
                // The folder is still there for the next load.
                .map_err(|_| Error::Recovery)?;
            return Err(error);
        }
    }
    // The edit is closed: it stays, whatever happens to the index now.
    let revision = journal.commit(&entry, &skipped)?;
    Ok(Outcome {
        number: Some(entry.number()),
        revision,
        changed: total.saturating_sub(skipped.len() as u64),
        conflicts: skipped.into_iter().map(Conflict::Block).collect(),
        chunks: touched,
    })
}

fn write(
    journal: &Journal,
    target: &mut impl Target,
    entry: &crate::journal::Entry,
    batches: &[Batch],
    physics: PhysicsPolicy,
    progress: &Progress,
    skipped: &mut Vec<Pos>,
) -> Result<()> {
    for batch in batches {
        if progress.is_cancelled() {
            return Err(Error::Cancelled);
        }
        journal.record(entry, batch)?;
        skipped.extend(target.write(&batch.changes, physics, Authority::Builder)?);
    }
    target.save_then(Box::new(journal.close()))
}

/// Call after a world was loaded and before anybody can change it. If it
/// holds a part of an edit, restore what was there before. Repeating this
/// after another crash is safe: it compares every block first.
pub fn recover(journal: &Journal, target: &mut impl Target) -> Result<Option<Recovered>> {
    let Some(unfinished) = journal.unfinished()? else {
        journal.settle()?;
        return Ok(None);
    };
    let mut recovered = Recovered {
        number: unfinished.number(),
        restored: 0,
        conflicts: Vec::new(),
    };
    for number in (0..unfinished.batches()).rev() {
        let changes = journal.batch(number)?.changes;
        target.hold(&chunks(&changes))?;
        let Inverse { changes, conflicts } = edit::rollback(&*target as &dyn View, changes)?;
        recovered.restored += (changes.blocks.len() + changes.displays.len()) as u64;
        recovered.conflicts.extend(conflicts);
        let missed = target.write(&changes, PhysicsPolicy::Quiet, Authority::Recovery)?;
        recovered.restored -= missed.len() as u64;
        recovered
            .conflicts
            .extend(missed.into_iter().map(Conflict::Block));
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
