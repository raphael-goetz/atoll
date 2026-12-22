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
and again in every tick that writes. A plan that asks for the physics policy
`Neighbors` is refused: it is not available yet.

A chunk that an edit reads or writes is held loaded. Its saved displays are
loaded with it, because the engine does that by itself only near a player.

## Where the journal lies

An edit is recorded twice, for two purposes:

- **The running edit** is the folder `atoll-edit` inside the world: a header
  and one file per batch with the old and new content of every block and
  display. It travels with each copy of the world.
- **The history** is a row in the store's edit index and one blob per batch.
  Undo reads it after the world was closed and opened again.

If the folder exists, the world may hold a part of an edit. Nothing else
decides that. Of the edit's own fields, only the index row names the builder.
The recorded contents can still hold personal data, see [Undo](#undo).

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

## Taking back an unfinished edit

Cancelling an edit, losing the permission and an engine error roll the edit
back at once. The row goes back to `Started` first, so that an interruption
after the folder was closed cannot pass the edit off as complete.

Rollback compares every position before it writes, so it can itself be
interrupted and repeated. A display keeps its UUID, so it is never restored
twice. A block that holds neither the old nor the new content was changed by
somebody else. It stays. The error then is `RolledBack` and lists these places;
otherwise the world is as it was before.

If the rollback fails too, the folder stays and the error is `Recovery`. The
next bulk step and the last save before the world closes try the rollback
again first. While it fails they fail too, and the world stays open. The log
names both errors, the one that stopped the edit and the one of the rollback.
What such a later repair leaves alone is logged, at most 100 places, and named
as `repaired` in the outcome of the next edit, undo or redo in that world.

A world that still has the folder is not published to the map catalog. The
catalog ignores files it does not know, so the folder would be lost and a part
of an edit would become a revision.

The recovery looks at the folder first, then at the index:

| Interrupted after | What is there | Recovery |
| --- | --- | --- |
| 1 | Row `Started`, no folder | Removes the row. The world never changed. |
| 2 or 3 | Folder without batches | Closes the folder and removes the row. |
| 4 | Batch recorded, its blocks unchanged | Compares each block, finds nothing to restore, closes. |
| 5, or in the middle of it | Any part of the batches so far | Restores the old content, last batch first, saves, closes and removes the row. |
| Save in 6, before the rename | Complete edit and its folder | Rolls back, as above. |
| 6 | Complete edit, no folder, row `Writing` | Sets the row to `Done`, if this session wrote it. |
| 7 | Leftovers outside the world | Deletes them. |

If the store fails in step 3, the folder is taken out again and nothing has
changed. If it fails in step 7, the error is `Unrecorded`: the world holds the
edit, but nobody can undo it. The revision rises all the same, so older plans
are refused as stale.

**After a killed process this recovery does not run on the world that was
open.** Every session starts from the branch head in a new directory, and no
host opens the old one again. See [Known limits](#known-limits).

The history follows the world. A row records the writer generation of its
session, and an undo or redo records it too. The transaction that
makes the last save a revision of the branch also marks what that generation
did as published.
When a project opens, unfinished rows of older generations are removed. So are
finished edits without the mark, and undos and redos without it are reset. The
branch head plays no part, because a change of the map's metadata moves it
too.

## Checkpoints and backups during an edit

**Rule: a copy of a world contains `atoll-edit` exactly as it was at the tick
boundary of the copy, and whoever loads a copy must run the recovery before
anybody can change the world.** No host loads such a copy yet. The recovery
takes the copy back to the state before the edit. It never needs the index or
a blob for that.

This works with the checkpoints of a running world because:

- A checkpoint ends with a pass inside a tick that copies everything that
  changed since. Blocks change only in a tick and their batch file is complete
  before. A copy with blocks of a batch has that batch.
- The folder leaves the world in the same tick that saved the last blocks. A
  copy has all blocks of the edit without the folder, or it has the folder.
- The index may say `Done` while an older copy still has the folder. The
  recovery rolls the copy back and removes the row: in that world the edit did
  not happen.

A checkpoint must not skip the folder. The copy is consistent during an edit,
but taking it can fail, see [Known limits](#known-limits). A copy of live files
that does not end inside a tick has no such boundary. It is consistent only
while no edit runs, as it is only reliable without other writes. A backup
should copy a published checkpoint.

A world and a store restored from different times can disagree. The world
decides. Undo compares every block, so a row for an edit that the world does
not have changes nothing and reports conflicts.

`atoll-build` calls the recovery when it opens a project. Today that settles
the index only, because the world comes from the catalog. A host that loads a
copy of a build world must call it too. A game server does not: it gets worlds
from the catalog, which never holds an unfinished edit.

### Tests

These exist against a simulated world in `crates/atoll-build/src/apply/tests.rs`:

- Stop at every write and at the save, load the last saved state, compare it
  with the state before. Includes a container and a turned display.
- Stop after the folder was closed: the edit stays.
- Take a copy at a batch boundary, finish the edit, load the copy.
- Rows left in each state without a folder.
- Cancel and lose the permission between batches, also with a place that
  somebody else changed.
- A failed rollback that is repeated in the same session.
- A session that is lost after edits, an undo or half an undo, followed by a
  new world from the same head or from one that moved meanwhile.

`crates/atoll-build/src/tests.rs` cuts, undoes and takes back displays in a
running engine without a player. It also repairs an unfinished edit before the
next step and before the last save.

These are still to be written, against a running engine:

- With checkpoints on an interval, fill a large volume, load every checkpoint
  taken meanwhile and compare it with the world before or after the edit.
- Kill the process during a batch, open the kept instance directory and
  compare. This needs a host that reopens the directory of an abandoned
  session, which is not built.
- Restore a backup taken during an edit together with a newer store.

## Undo

A builder can undo their own finished edits. A block goes back only if it still
is what the edit left there. The others stay and are listed as conflicts.
What the edit itself skipped is never touched.

A block entity that ticks changes by itself. Its counters, such as a hopper's
cooldown or a furnace's burn time, are recorded and restored but do not count
as a difference.

A display that carries or rides another entity is left alone, because the
engine cannot mount it again. Cuts and copies skip it and list it. Undo and
rollback report it as a conflict.

By default a builder keeps 100 edits per branch, and the history of one map may
take 2 GiB. The oldest go first.

The index is registered with the [privacy registry](privacy.md). Whoever
collects unused blobs must add `atoll_store::edits::roots` to the live set, or
undo loses its data.

An erasure removes the rows, not the blobs. Signs and player heads in the
recorded contents can hold names and player IDs, as they can in the map files
themselves. No document says yet what an erasure means for map files. **That is
open, for the maps and for these blobs.**

## Schematics

A file can come from anywhere, so a schematic brings no operator powers. The
paste keeps the blocks and leaves out:

- the right to run commands (`allow_op_features`) on signs;
- the data of command, structure, jigsaw and test instance blocks;
- everything but the `id` in the entity data of a `spawner` and a
  `trial_spawner`: what it spawns next, what it may spawn, and both
  configurations of a trial spawner. That data could be a minecart with a
  command and a place on a powered rail;
- all displays and the data of all block entities, if the file's data version
  is not the server's, because the engine would misread them;
- displays with a block or a text that the engine cannot read;
- entities that are no displays, and passengers of displays.

The clipboard, the preview and the result name what is missing, with the
version where that is the reason. They do not mention the first.

The game writes the block of a display as a name with properties and its text
as a component. Both are translated to what the engine reads, a number and
JSON. A plain string is the text itself, unless it is a component written as
JSON: the engine and older versions of the game write those.

A falling block with the data of a command block is no second way in. A
schematic brings no falling blocks, and one from a spawner has only its `id`
left. The engine also never lets a command block land: it accepts one only from
a player in creative mode, so the falling block drops as an item. A command
block could otherwise start by itself, if its place has redstone power.

## Known limits

- The largest edit is 2,097,152 blocks and 1,024 chunks. A host can only lower
  that.
- The journal protects a cancel, a lost permission and an engine error while
  the process lives, and stops a half edit from being published. After a killed
  process the unsaved session is lost as before, because no host reopens its
  directory.
- The physics policy `Neighbors` is not available yet. Its updates would change
  blocks of the same edit after they were recorded.
- Custom blocks notify their neighbors all the same.
- Every bulk step ends with a save of the whole world inside one tick, also an
  edit of one block and its undo. The log names the time as `elapsed_ms`. In a
  world with 1,024 changed chunks and a display in each it took 98 ms after an
  edit of about a million blocks, and 104 ms after an edit of one block, once
  each in a test build on a laptop with four fast cores. That is two ticks,
  far beyond the 8 ms budget of an edit.
- Chunks load one after another. In the same world, 1,024 saved chunks took
  350 ms and the displays in them 72 ms more, at most 0.4 ms for one chunk. No
  tick waits for that, but the builder does.
- The ticks that write look at the clock at every change, so each can exceed
  its budget by one change.
- Pruned history frees no disk space until a collection with
  `atoll_store::edits::roots` in its live set runs, which is part 2. Every edit,
  undo and redo writes its blobs. A plain edit of 2,097,152 blocks records about
  18 bytes per block, near 38 MB, and its undo the same again. The 2 GiB per map
  count the rows that are left, not the disk.
- Memory is bounded per call, not in sum. A prepared edit may hold 512 MiB and
  outlives the lock, and so may a clipboard. A second caller doubles it, and so
  does each further project. Undo decodes all batches into one list without a
  memory check. A host setting for the limits does not exist yet; only a plan
  can lower them.
- A checkpoint during an edit can fail. The journal writes into the world
  folder outside the tick. `Writer::publish` hashes the world twice and fails
  with "world changed during verification" if a batch file appears in between.
  A checkpoint that copies inside the tick avoids that, but refuses more than a
  fixed number of bytes, and a batch file plus its region files counts.
- A mirrored display with its own translation or rotation is refused.
