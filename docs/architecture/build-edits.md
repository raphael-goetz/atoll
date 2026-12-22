# Bulk edits of build worlds

`atoll-build` plans, journals and undoes bulk edits. `atoll-pumpkin` reads the
world and writes the blocks. Commands, operations, the wand and Studio are
adapters on top and are not part of this page.

## Parts

| Part | Place | Knows |
| --- | --- | --- |
| Core: selection, mask, pattern, transform, clipboard, plan, undo | `crates/atoll-build/src/edit/` | A read view of a world and the block registry, both as traits |
| Journal | `crates/atoll-build/src/journal.rs` | The world's directory and the store |
| Order of the steps, undo, recovery | `crates/atoll-build/src/apply.rs` | The world as the trait `Target` |
| Live world | `crates/atoll-build/src/bulk.rs` | The engine. Offers the methods of `Edit` |
| Writes in the tick | `crates/atoll-pumpkin/src/edits.rs` | Pumpkin |
| Edit index | `crates/atoll-store/src/edits.rs` | Rows and blob names |

A plan names its selection, mask, operation, seed, physics policy, limits and
base revision. The revision is the branch head and a counter that every
finished edit, undo and redo raises. Changes come out in a fixed order that
depends only on the plan and the world, so the preview and the edit agree.

Limits, chunks, memory and permission are checked before a chunk is loaded and
long before the first write. Permission is asked for the whole affected volume
and again in every tick that writes.

## Where the journal lies

An edit is recorded twice, for two purposes:

- **The running edit** is the folder `atoll-edit` inside the world: a header
  and one file per batch with the old and new content of every block and
  display. It travels with each copy of the world.
- **The history** is a row in the store's edit index and one blob per batch.
  Undo reads it after the world was closed and opened again.

If the folder exists, the world may hold a part of an edit. Nothing else
decides that. Only the index row names the builder; the folder and the blobs
name nobody.

## Order of the steps

1. Add the row to the index, state `Started`.
2. Prepare the folder outside the world and rename it into the world.
3. Set the row to `Writing`.
4. For each batch: write the blob, add it to the row, then move the batch file
   into the folder. Each is flushed to disk.
5. Write that batch to the world, over as many ticks as the budget needs.
6. After the last batch, in one tick: save the world, then rename the folder
   out of it. **This rename completes the edit.**
7. Set the row to `Done`, raise the counter and remove old history.
8. Delete what is left outside the world.

A batch is therefore on disk before its first block changes. Undo and redo run
through the same steps. They end by changing the state of the edit they
reverse and leave no history of their own.

## What a crash leaves behind

The next load looks at the folder first, then at the index, before anybody can
join.

| Crash after | On disk | Next load |
| --- | --- | --- |
| 1 | Row `Started`, no folder | Removes the row. The world never changed. |
| 2 or 3 | Folder without batches | Closes the folder and removes the row. |
| 4 | Batch recorded, its blocks unchanged | Compares each block, finds nothing to restore, closes. |
| 5, or in the middle of it | Any part of the batches so far is in the saved files | Restores the old content, last batch first, saves, closes and removes the row. |
| Save in 6, before the rename | Complete edit and its folder | Rolls back, as above. |
| 6 | Complete edit, no folder, row `Writing` | Sets the row to `Done`. |
| 7 | Leftovers outside the world | Deletes them. |

Rollback compares every position before it writes, so it can itself be
interrupted and repeated. A display keeps its UUID, so it is never restored
twice. A block that holds neither the old nor the new content was changed by
somebody else. It stays and is reported.

Cancelling an edit, losing the permission and an engine error run the same
rollback at once. The row goes back to `Started` first, so that a crash after
the folder was closed cannot pass the edit off as complete. If the rollback
fails too, the folder stays for the next load.

A closed world that still has the folder is not published to the map catalog.
The catalog ignores files it does not know, so the folder would be lost and a
part of an edit would become a revision. The session keeps its lease and its
files instead and reports that it needs recovery.

## Checkpoints and backups during an edit

**Rule: a copy of a world contains `atoll-edit` exactly as it was at the tick
boundary of the copy, and whoever loads a copy runs the recovery before
anybody can change the world.** The copy then goes back to the state before
the edit. It never needs the index or a blob for that.

This works with the checkpoints of a running world because:

- A checkpoint ends with a pass inside a tick that copies everything that
  changed since. Blocks change only in a tick and their batch file is complete
  before. A copy with blocks of a batch has that batch.
- The folder leaves the world in the same tick that saved the last blocks. A
  copy has all blocks of the edit without the folder, or it has the folder.
- The index may say `Done` while an older copy still has the folder. The copy
  is rolled back and the row removed: in that world the edit did not happen.

A checkpoint must not skip the folder and need not wait for an edit. A copy of
live files that does not end inside a tick has no such boundary. It is
consistent only while no edit runs, as it is only reliable without other
writes. A backup should copy a published checkpoint.

A world and a store restored from different times can disagree. The world
decides. Undo compares every block, so a row for an edit that the world does
not have changes nothing and reports conflicts.

Recovery runs when `atoll-build` opens a project. Another host that loads a
copy of a build world must do the same. A game server does not: it gets worlds
from the catalog, which never holds an unfinished edit.

### Tests

These exist against a simulated world in `crates/atoll-build/src/apply/tests.rs`:

- Stop at every write and at the save, load the last saved state, compare it
  with the state before. Includes a container and a turned display.
- Stop after the folder was closed: the edit stays.
- Take a copy at a batch boundary, finish the edit, load the copy.
- Rows left in each state without a folder.
- Cancel and lose the permission between batches.

These are still to be written, against a running engine:

- With checkpoints on an interval, fill a large volume, load every checkpoint
  taken meanwhile and compare it with the world before or after the edit.
- Kill the process during a batch, open the kept instance directory and
  compare. A project does not reopen the directory of an abandoned session
  yet: it starts from the branch head.
- Restore a backup taken during an edit together with a newer store.

## Undo

A builder can undo their own finished edits. A block goes back only if it still
is what the edit left there. The others stay and are listed as conflicts.
Positions the edit skipped are never touched.

By default a builder keeps 100 edits per branch, and the history of one map may
take 2 GiB. The oldest go first.

The index is registered with the [privacy registry](privacy.md). Whoever
collects unused blobs must add `atoll_store::edits::roots` to the live set, or
undo loses its data.

## Known limits

- The largest edit is 2,097,152 blocks and 1,024 chunks. A host can only lower
  that.
- With the physics policy `Neighbors`, blocks next to the edit may change.
  They are not journaled and not part of the undo.
- Custom blocks notify their neighbors under both policies.
- Item displays lose their item when they are removed and restored, because
  Pumpkin does not save it yet.
- A mirrored display with its own translation or rotation is refused.
