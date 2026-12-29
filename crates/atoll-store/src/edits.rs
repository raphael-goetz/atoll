//! Index of world edits. The old and new blocks of an edit are blobs; this
//! table says whose edit they belong to, how far it got and what is left of a
//! builder's history. Only the row names the builder. An erasure deletes rows;
//! what it means for names inside recorded signs and player heads is open, as
//! it is for the map files.
//!
//! Pass [`roots`] to every collection of the shared blob pool.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
};

use atoll_types::{OperationId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{BlobId, ReadTransaction, Result, Table, WriteTransaction};

/// A branch of a map: scope, map ID and branch name.
pub type EditBranch = (String, String, String);
type Key = (String, String, String, u64);

const EDITS: Table<Key, EditRow> = Table::new("build.edits", 1);
const REVISIONS: Table<EditBranch, EditRevision> = Table::new("build.edit_revisions", 1);

/// Every table of this module, for the privacy inventory.
pub const TABLES: &[&str] = &[EDITS.name, REVISIONS.name];

/// How many edits have changed an open branch since its head was published.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EditRevision {
    /// Head the counter belongs to. Another head starts at zero.
    pub head: BlobId,
    /// Edits, undos and redos committed on this head.
    pub counter: u64,
    /// Number of the next edit, unique for the life of the branch.
    next: u64,
}

/// Progress of an edit. The order is the order of the steps.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditState {
    /// Announced, or about to be rolled back. If the world has no journal
    /// folder, it has no block of this edit either.
    Started,
    /// The journal folder exists. Any batch in it may be in the world.
    Writing,
    /// Complete and saved.
    Done,
    /// Taken back by its builder.
    Undone,
}

/// What an entry does.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditKind {
    /// A new edit.
    Edit,
    /// Takes back the edit with this number.
    Undo(u64),
    /// Repeats the edit with this number.
    Redo(u64),
}

/// One edit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EditRow {
    /// Names the journal folder inside the world.
    pub id: OperationId,
    /// Subject ID of the builder.
    pub actor: String,
    /// When it started.
    pub at: Timestamp,
    /// Writer generation of the world.
    pub generation: u64,
    /// Whether that world became a revision of the branch.
    pub published: bool,
    /// The first undo or redo since the last published revision.
    pub switched: Option<EditSwitch>,
    /// New edit, undo or redo.
    pub kind: EditKind,
    /// Progress.
    pub state: EditState,
    /// Summary of the plan. Holds no name and no text a person wrote.
    pub plan: Value,
    /// Batches in the whole edit.
    pub total: u32,
    /// Batches journaled so far, in order.
    pub batches: Vec<BlobId>,
    /// Blocks and displays the edit left alone.
    pub skipped: Option<BlobId>,
    /// Bytes of all batches.
    pub bytes: u64,
}

/// An undo or redo of an edit, as far as it takes to forget it again.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EditSwitch {
    /// Writer generation of the world it happened in.
    pub generation: u64,
    /// State of the edit when that world was opened.
    pub before: EditState,
    /// Cumulative exclusions in this writer's world, until it is published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_skipped: Option<BlobId>,
}

/// How much history to keep.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EditHistory {
    /// Finished edits per builder and branch.
    pub edits: usize,
    /// Journal bytes of all finished edits in one map.
    pub bytes: u64,
}

impl Default for EditHistory {
    fn default() -> Self {
        Self {
            edits: 100,
            bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

fn key((scope, map, branch): &EditBranch, number: u64) -> Key {
    (scope.clone(), map.clone(), branch.clone(), number)
}

fn finished(row: &EditRow) -> bool {
    matches!(row.state, EditState::Done | EditState::Undone)
}

/// The edit counter of a branch under this head.
pub fn counter(tx: &impl ReadTransaction, branch: &EditBranch, head: BlobId) -> Result<u64> {
    Ok(tx
        .get(REVISIONS, branch)?
        .filter(|row| row.value.head == head)
        .map_or(0, |row| row.value.counter))
}

fn revise(
    tx: &mut impl WriteTransaction,
    branch: &EditBranch,
    head: BlobId,
    change: impl FnOnce(&mut EditRevision),
) -> Result<EditRevision> {
    let mut row = tx.get(REVISIONS, branch)?.map_or(
        EditRevision {
            head,
            counter: 0,
            next: 1,
        },
        |row| row.value,
    );
    if row.head != head {
        row.head = head;
        row.counter = 0;
    }
    change(&mut row);
    tx.put(REVISIONS, branch, &row, None)?;
    Ok(row)
}

/// Announce an edit and return its number.
pub fn start(
    tx: &mut impl WriteTransaction,
    branch: &EditBranch,
    head: BlobId,
    row: &EditRow,
) -> Result<u64> {
    let number = revise(tx, branch, head, |revision| revision.next += 1)?.next - 1;
    tx.put(EDITS, &key(branch, number), row, Some(0))?;
    Ok(number)
}

/// Change a row. Returns false if it is gone: an erasure may remove the row of
/// a running edit, which then finishes without a history entry.
pub fn update(
    tx: &mut impl WriteTransaction,
    branch: &EditBranch,
    number: u64,
    change: impl FnOnce(&mut EditRow),
) -> Result<bool> {
    let key = key(branch, number);
    let Some(mut row) = tx.get(EDITS, &key)? else {
        return Ok(false);
    };
    change(&mut row.value);
    tx.put(EDITS, &key, &row.value, Some(row.version))?;
    Ok(true)
}

/// Remove a row whose edit never happened or was rolled back.
pub fn discard(tx: &mut impl WriteTransaction, branch: &EditBranch, number: u64) -> Result<()> {
    tx.delete(EDITS, &key(branch, number), None)?;
    Ok(())
}

/// Finish an edit and raise the counter. An undo or redo leaves no entry of
/// its own: it changes the state of the edit it belongs to.
pub fn commit(
    tx: &mut impl WriteTransaction,
    branch: &EditBranch,
    head: BlobId,
    number: u64,
    skipped: Option<BlobId>,
) -> Result<u64> {
    if let Some(row) = get(tx, branch, number)? {
        // A closed edit may have recorded its exclusions before a restart.
        let skipped = skipped.or(row.skipped);
        let (of, state) = match row.kind {
            EditKind::Edit => (number, EditState::Done),
            EditKind::Undo(of) => (of, EditState::Undone),
            EditKind::Redo(of) => (of, EditState::Done),
        };
        if of == number {
            update(tx, branch, number, |row| {
                row.state = state;
                row.skipped = skipped;
            })?;
        } else {
            let generation = row.generation;
            update(tx, branch, of, |row| {
                // Several switches in one world count as one.
                if row
                    .switched
                    .is_none_or(|last| last.generation != generation)
                {
                    row.switched = Some(EditSwitch {
                        generation,
                        before: row.state,
                        pending_skipped: None,
                    });
                }
                if let Some(last) = &mut row.switched {
                    last.pending_skipped = skipped.or(last.pending_skipped);
                }
                row.state = state;
            })?;
            discard(tx, branch, number)?;
        }
    }
    Ok(revise(tx, branch, head, |revision| revision.counter += 1)?.counter)
}

/// Read one entry.
pub fn get(tx: &impl ReadTransaction, branch: &EditBranch, number: u64) -> Result<Option<EditRow>> {
    Ok(tx.get(EDITS, &key(branch, number))?.map(|row| row.value))
}

/// Every entry of a branch, oldest first.
pub fn list(tx: &impl ReadTransaction, branch: &EditBranch) -> Result<Vec<(u64, EditRow)>> {
    let mut rows = Vec::new();
    tx.visit(EDITS, |(scope, map, name, number), row| {
        if (&scope, &map, &name) == (&branch.0, &branch.1, &branch.2) {
            rows.push((number, row.value));
        }
        Ok(())
    })?;
    // Keys are visited in the order of their encoding, 10 before 9.
    rows.sort_unstable_by_key(|(number, _)| *number);
    Ok(rows)
}

/// An entry of the index as the last revision has it, or the open world of the
/// writer generation `live`. An edit that was lost with its world is absent,
/// and an undo or redo that was lost did not happen.
pub fn current(mut row: EditRow, live: Option<u64>) -> Option<EditRow> {
    if !row.published && Some(row.generation) != live {
        return None;
    }
    if let Some(last) = row.switched {
        if Some(last.generation) == live {
            row.skipped = last.pending_skipped.or(row.skipped);
        } else {
            row.state = last.before;
            row.switched = None;
        }
    }
    finished(&row).then_some(row)
}

/// Drop the oldest finished edits beyond the limits. A single edit above the
/// byte limit keeps no history at all. Returns the number of dropped entries.
pub fn prune(
    tx: &mut impl WriteTransaction,
    branch: &EditBranch,
    limits: EditHistory,
) -> Result<usize> {
    let mut rows = Vec::new();
    tx.visit(EDITS, |key: Key, row| {
        if key.0 == branch.0 && key.1 == branch.1 && finished(&row.value) {
            rows.push((row.value.at, key, row.value.actor, row.value.bytes));
        }
        Ok(())
    })?;
    // Newest first, so that the budget is spent on what is undone first.
    rows.sort_unstable_by_key(|(at, key, ..)| Reverse((*at, key.3)));
    let mut kept: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut bytes = 0_u64;
    let mut dropped = 0;
    for (_, key, actor, size) in rows {
        let count = kept.entry((key.2.clone(), actor)).or_default();
        if *count < limits.edits {
            if let Some(sum) = bytes.checked_add(size).filter(|sum| *sum <= limits.bytes) {
                bytes = sum;
                *count += 1;
                continue;
            }
            // Nothing older may stay, however small it is.
            bytes = u64::MAX;
        }
        tx.delete(EDITS, &key, None)?;
        dropped += 1;
    }
    Ok(dropped)
}

/// Note that the world of a writer generation became a revision of the
/// branch: what was finished in it is there to stay.
pub fn publish(tx: &mut impl WriteTransaction, branch: &EditBranch, generation: u64) -> Result<()> {
    for (number, row) in list(tx, branch)? {
        let made = row.generation == generation && finished(&row);
        let switched = row
            .switched
            .is_some_and(|last| last.generation == generation);
        if made || switched {
            update(tx, branch, number, |row| {
                row.published |= made;
                if switched && let Some(last) = row.switched.take() {
                    row.skipped = last.pending_skipped.or(row.skipped);
                }
            })?;
        }
    }
    Ok(())
}

/// Forget what older writer generations finished in worlds that never became a
/// revision: their edits are gone, and their undos and redos of older edits
/// did not happen. The branch head says nothing about that, because other
/// changes of a map move it too. Returns the number of changed entries.
pub fn drop_lost(
    tx: &mut impl WriteTransaction,
    branch: &EditBranch,
    generation: u64,
) -> Result<usize> {
    let mut changed = 0;
    for (number, row) in list(tx, branch)? {
        if !finished(&row) {
            continue;
        }
        if row.generation < generation && !row.published {
            discard(tx, branch, number)?;
        } else if let Some(last) = row.switched
            && last.generation < generation
        {
            update(tx, branch, number, |row| {
                row.state = last.before;
                row.switched = None;
            })?;
        } else {
            continue;
        }
        changed += 1;
    }
    Ok(changed)
}

/// Blobs the index still needs.
pub fn roots(tx: &impl ReadTransaction, live: &mut HashSet<BlobId>) -> Result<()> {
    tx.visit(EDITS, |_: Key, row| {
        live.extend(row.value.batches);
        live.extend(row.value.skipped);
        live.extend(row.value.switched.and_then(|last| last.pending_skipped));
        Ok(())
    })
}

fn owned(
    tx: &impl ReadTransaction,
    matches: impl Fn(&EditRow) -> bool,
) -> Result<Vec<(Key, EditRow)>> {
    let mut rows = Vec::new();
    tx.visit(EDITS, |key: Key, row| {
        if matches(&row.value) {
            rows.push((key, row.value));
        }
        Ok(())
    })?;
    Ok(rows)
}

/// Whether one of these subject IDs has a history.
pub fn discover(tx: &impl ReadTransaction, subjects: &[String]) -> Result<bool> {
    Ok(!owned(tx, |row| subjects.contains(&row.actor))?.is_empty())
}

/// When a person edited and how much, excluding expired history even before a sweep.
pub fn export(
    tx: &impl ReadTransaction,
    subjects: &[String],
    cutoff: Timestamp,
) -> Result<Vec<Value>> {
    let mut rows = owned(tx, |row| subjects.contains(&row.actor) && row.at > cutoff)?;
    rows.sort_unstable_by_key(|(_, row)| row.at);
    Ok(rows
        .into_iter()
        .map(|(_, row)| json!({"at": row.at, "state": row.state, "bytes": row.bytes}))
        .collect())
}

/// Remove a person's history. The blocks stay, and nobody can undo them any
/// more. A running edit still ends properly: its journal is in the world.
pub fn erase(tx: &mut impl WriteTransaction, subjects: &[String]) -> Result<()> {
    for (key, _) in owned(tx, |row| subjects.contains(&row.actor))? {
        tx.delete(EDITS, &key, None)?;
    }
    Ok(())
}

/// Finished edits at or before the cutoff.
pub fn expired(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize> {
    Ok(owned(tx, |row| finished(row) && row.at <= cutoff)?.len())
}

/// Remove finished edits at or before the cutoff.
pub fn retain(tx: &mut impl WriteTransaction, cutoff: Timestamp) -> Result<usize> {
    let rows = owned(tx, |row| finished(row) && row.at <= cutoff)?;
    for (key, _) in &rows {
        tx.delete(EDITS, key, None)?;
    }
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{Storage, Store};

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn branch(name: &str) -> EditBranch {
        ("local".into(), "map".into(), name.into())
    }

    fn row(actor: &str, age: u64, bytes: u64) -> EditRow {
        EditRow {
            id: OperationId::generate(),
            actor: actor.into(),
            at: Timestamp::now()
                .checked_sub(Duration::from_secs(age))
                .expect("a recent time"),
            generation: 1,
            published: false,
            switched: None,
            kind: EditKind::Edit,
            state: EditState::Started,
            plan: Value::Null,
            total: 1,
            batches: vec![BlobId::digest(&age.to_le_bytes())],
            skipped: None,
            bytes,
        }
    }

    fn numbers(store: &Store, branch: &EditBranch) -> Result<Vec<u64>> {
        store.read(|tx| Ok(list(tx, branch)?.into_iter().map(|(n, _)| n).collect()))
    }

    #[test]
    fn the_counter_follows_commits_and_restarts_with_the_head() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let (main, a, b) = (branch("main"), BlobId::digest(b"a"), BlobId::digest(b"b"));
        let first = store.write(|tx| start(tx, &main, a, &row("one", 9, 1)))?;
        assert_eq!(store.read(|tx| counter(tx, &main, a))?, 0);
        assert_eq!(store.write(|tx| commit(tx, &main, a, first, None))?, 1);
        let second = store.write(|tx| start(tx, &main, a, &row("one", 8, 1)))?;
        assert_eq!((first, second), (1, 2));
        store.write(|tx| discard(tx, &main, second))?;
        assert_eq!(store.read(|tx| counter(tx, &main, a))?, 1);
        assert_eq!(store.read(|tx| counter(tx, &main, b))?, 0);

        // An undo changes its edit and leaves no entry. Numbers never repeat.
        let mut undo = row("one", 7, 1);
        undo.kind = EditKind::Undo(first);
        let undo = store.write(|tx| start(tx, &main, b, &undo))?;
        assert_eq!(undo, 3);
        assert_eq!(store.write(|tx| commit(tx, &main, b, undo, None))?, 1);
        assert_eq!(numbers(&store, &main)?, [first]);
        let state = store.read(|tx| get(tx, &main, first))?.map(|row| row.state);
        assert_eq!(state, Some(EditState::Undone));

        // A row erased while its edit runs does not stop the edit.
        store.write(|tx| erase(tx, &["one".into()]))?;
        assert!(!store.write(|tx| update(tx, &main, first, |_| ()))?);
        assert_eq!(store.write(|tx| commit(tx, &main, b, first, None))?, 2);
        assert!(numbers(&store, &main)?.is_empty());
        Ok(())
    }

    #[test]
    fn skipped_positions_follow_the_world_that_was_published() -> TestResult {
        let legacy: EditSwitch = serde_json::from_value(json!({
            "generation": 1, "before": "done"
        }))?;
        assert_eq!(legacy.pending_skipped, None);

        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let main = branch("main");
        let head = BlobId::digest(b"head");
        let saved = BlobId::digest(b"saved");
        let pending = BlobId::digest(b"pending");
        let number = store.write(|tx| {
            let number = start(tx, &main, head, &row("one", 9, 1))?;
            commit(tx, &main, head, number, Some(saved))?;
            publish(tx, &main, 1)?;
            let mut undo = row("one", 8, 1);
            undo.generation = 2;
            undo.kind = EditKind::Undo(number);
            let inverse = start(tx, &main, head, &undo)?;
            commit(tx, &main, head, inverse, Some(pending))?;
            Ok(number)
        })?;
        let mut live = HashSet::new();
        store.read(|tx| roots(tx, &mut live))?;
        assert!(live.contains(&saved) && live.contains(&pending));
        let read = || store.read(|tx| get(tx, &main, number));
        assert_eq!(
            current(read()?.unwrap(), Some(2)).unwrap().skipped,
            Some(pending)
        );
        assert_eq!(
            current(read()?.unwrap(), None).unwrap().skipped,
            Some(saved)
        );
        store.write(|tx| drop_lost(tx, &main, 3))?;
        let recovered = read()?.unwrap();
        assert_eq!(recovered.state, EditState::Done);
        assert_eq!(recovered.skipped, Some(saved));
        assert!(recovered.switched.is_none());
        Ok(())
    }

    #[test]
    fn history_drops_the_oldest_per_builder_and_over_the_map_budget() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let head = BlobId::digest(b"head");
        let (main, side) = (branch("main"), branch("side"));
        let add = |branch: &EditBranch, row: EditRow| {
            store.write(|tx| {
                let number = start(tx, branch, head, &row)?;
                commit(tx, branch, head, number, None)?;
                Ok(number)
            })
        };
        for age in (1..=12).rev() {
            add(&main, row("one", age * 10, 10))?;
        }
        add(&main, row("two", 500, 10))?;
        add(&side, row("one", 400, 10))?;
        let running = store.write(|tx| start(tx, &main, head, &row("one", 900, 10)))?;
        let limits = |edits, bytes| EditHistory { edits, bytes };
        let prune = |limits| store.write(|tx| prune(tx, &main, limits));
        assert_eq!(prune(limits(10, 1000))?, 2);
        // The other builder, the other branch and the running edit stay.
        assert_eq!(numbers(&store, &main)?[..2], [3, 4]);
        assert_eq!(numbers(&store, &main)?.len(), 12);
        assert_eq!(numbers(&store, &side)?.len(), 1);
        // 12 finished edits of 10 bytes in this map, of both branches.
        assert_eq!(prune(limits(10, 95))?, 3);
        assert!(numbers(&store, &side)?.is_empty());
        assert_eq!(numbers(&store, &main)?[0], 4);
        assert_eq!(prune(limits(10, 9))?, 9);
        assert_eq!(numbers(&store, &main)?, [running]);
        let mut live = HashSet::new();
        store.read(|tx| roots(tx, &mut live))?;
        assert_eq!(
            live,
            HashSet::from([BlobId::digest(&900_u64.to_le_bytes())])
        );
        // Edits of an older generation are gone with its world, unless that was
        // published. The running one is not finished.
        let lost = |generation| store.write(|tx| drop_lost(tx, &main, generation));
        let kept = add(&main, row("one", 2, 1))?;
        store.write(|tx| publish(tx, &main, 1))?;
        let last = add(&main, row("one", 1, 1))?;
        assert_eq!(lost(1)?, 0, "the same writer");
        assert_eq!(numbers(&store, &main)?, [running, kept, last]);
        assert_eq!(lost(2)?, 1);
        assert_eq!(numbers(&store, &main)?, [running, kept]);
        Ok(())
    }

    #[test]
    fn a_person_can_be_found_exported_erased_and_expired() -> TestResult {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let (main, head) = (branch("main"), BlobId::digest(b"head"));
        for (actor, age) in [("one", 100), ("two", 5000), ("two", 1)] {
            store.write(|tx| {
                let number = start(tx, &main, head, &row(actor, age, 3))?;
                commit(tx, &main, head, number, None)
            })?;
        }
        let one = ["nobody".to_owned(), "one".to_owned()];
        assert!(store.read(|tx| discover(tx, &one))?);
        let cutoff = Timestamp::now()
            .checked_sub(Duration::from_secs(1000))
            .ok_or("time")?;
        let rows = store.read(|tx| export(tx, &one, cutoff))?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["bytes"], 3);
        assert!(!json!(rows).to_string().contains("\"one\""), "names nobody");
        store.write(|tx| erase(tx, &one))?;
        assert!(!store.read(|tx| discover(tx, &one))?);

        let two = ["two".to_owned()];
        let rows = store.read(|tx| export(tx, &two, cutoff))?;
        assert_eq!(rows.len(), 1);
        let boundary = serde_json::from_value(rows[0]["at"].clone())?;
        assert!(store.read(|tx| export(tx, &two, boundary))?.is_empty());
        assert_eq!(store.read(|tx| expired(tx, boundary))?, 2);
        assert_eq!(store.read(|tx| expired(tx, cutoff))?, 1);
        assert_eq!(store.write(|tx| retain(tx, cutoff))?, 1);
        assert_eq!(numbers(&store, &main)?.len(), 1);
        Ok(())
    }
}
