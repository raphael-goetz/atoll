# Bulk edits of build worlds

`atoll-build` plans, journals and undoes bulk edits. `atoll-pumpkin` reads the
world and writes the blocks. Commands, the wand and the operations are thin
adapters on top, see [How builders reach it](#how-builders-reach-it).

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
depends only on the plan and the world. The plan for `build.edit` includes a
digest of the ordered block and display changes, including their old and new
contents. A hand edit that moves a mask match invalidates the plan even if
the counts and the branch head stay the same.

Limits, chunks, memory and permission are checked before a chunk is loaded and
long before the first write. Permission is asked for the whole affected volume,
then for every changed place before the journal starts, and again in every tick
that writes. A plan that asks for the physics policy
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
   The batch file reserves one byte per change. Each tick marks the changes
   it wrote or skipped before a checkpoint can copy the world. The worker
   flushes those marks after the batch. Before closing the edit it records
   skipped positions in the index so recovery can finish the history entry.
6. After the last batch, in one tick, save the world, record the result of
   an in-game command and rename the folder out of the world.
   **This rename completes the edit.**
7. Set the row to `Done`, raise the counter and remove old history.
8. Delete what is left outside the world.

A batch is therefore on disk before its first block changes. Undo and redo run
through the same steps. They end by changing the state of the edit they
reverse and leave no history of their own.

## Taking back an unfinished edit

Cancelling an edit, losing the permission and an engine error roll the edit
back at once. The row goes back to `Started` first, so that an interruption
after the folder was closed cannot pass the edit off as complete.

Rollback only takes back changes marked as written. It compares each block,
including container contents, and each display again. It can be interrupted
and repeated. A skipped position or a later change stays in place and is
reported in `RolledBack`. An untouched position stays out of the report.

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
| 4 | Batch recorded, its blocks unchanged | Finds no completed writes and closes. |
| 5, or in the middle of it | Any part of the batches so far | Reverses completed writes that still match, last batch first, saves, closes and removes the row. |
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
If the edit, an undo or a redo skipped a block or display, later steps for
that edit leave it alone. These exclusions follow the saved world. Losing
an unpublished session also discards the exclusions it added. Old history
cannot identify conflicts that an earlier version did not record.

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

## How builders reach it

`atoll up` hosts the build worlds in its own process, because only that process
owns the store. `BuildNetwork` in `crates/atoll-build/src/network.rs` keeps
them:

- A world opens on the first visit of a builder or the first operation that
  needs blocks. `build.history` and `build.edits` read the index in the store
  and open none. It is saved and closed 60 seconds after the last visit, edit
  and checked plan. The host looks every five seconds.
- Visitors do not count. If only visitors are in a world for 60 seconds, they
  are told so once and sent to a lobby, and it closes. If no lobby takes them,
  the host tries again every five seconds. They cannot open a world, and
  neither can a plan or an export of an account without edit access. So a right
  to read never keeps a branch claimed.
- At most two worlds are open only because of one account's plans, exports and
  edits that have not started. A third is refused with a conflict. A visit or
  the start of an edit makes a world count no longer. An apply counts like a
  plan, because the world opens before its plan is looked up.
- At most eight worlds are open at a time (`MAX_OPEN` in `network.rs`). The
  next one is answered with `unavailable` and that number. Each world is a
  whole engine in the process that also runs the proxy and the API. An idle
  build server was [measured](distros.md) at about 47.5 MiB, without the
  chunks that builders load, and its tick threads compete with the proxy. The
  number itself is a cautious choice, not a measurement. A build instance on a
  node of its own would lift it.
- An open world is a server of its own in the proxy's directory, marked as
  hosted. It takes no lobby traffic and is named only by `/build open`. The
  engine accepts only logins that the proxy forwards.
- `/build` is answered in the proxy's process. No game server sees it. The
  player acts as the staff account linked to the character, and every check
  reads the link, the account and its roles again.
- `crates/atoll/src/up/build.rs` joins the three. `atoll-build` does not know
  the proxy or the account system.
- The host is the only one of its store. A branch that is still claimed when it
  starts was left by a host that was killed. The host retires the claim, and
  the project continues from the last saved revision. The files of the lost session stay
  under `build/` in the data directory. After a failed last save it does not,
  see [Saves](#saves).

An operation prepares the edit, which gives the plan, and prepares it again to
apply it. The transaction that writes the audit record also puts the start of
the run into the outbox. The host starts a run only from there, so no edit
changes a block without a record. A checked edit that nobody starts is dropped
after 60 seconds, and each caller has at most two. A third is refused. It never
takes the place of an earlier one, whose record may exist already. A plan alone
takes no place. `build.cancel` signals the live run only after the cancellation
and its audit record commit. A failed request leaves the run alone. Replaying a
receipt does not signal the run again.

A command in the game takes the same way without a stored plan. If the edit
covers more than 32,768 blocks, the builder reads volume, changes, displays and
chunks and has to type `/build confirm`. The number is a cube of 32 blocks:
larger than what one places by eye, small enough that a slip with a corner is
noticed. An undo does not ask. An edit through the API always has its plan.

A bulk edit, undo or redo in the game must save its audit record before
the journal closes. It names the account, map, branch, kind, box, counts
and result. An undo or redo names the original edit instead of the box.
A failed audit write triggers rollback. If the final rename fails after
the audit succeeds, the log can also contain a failure for the same command.
Failed and cancelled attempts are logged when the store is available.
Entering a project leaves `build.open`. Blocks placed by hand leave no record.
`build.edits` lists the index of a project for holders of `maps.audit`, with its
network selected. The built-in roles `owner`, `admin` and `duty.audit` have it,
for one network or for all. `audit.read` cannot be held for a network, and a
map lives in one. As with the audit log, no API or agent token and no linked
character gets this grant. The list is an audit view: **a map's own access list
does not hide it from these three roles**, although it does hide
`build.history`. They are the roles that read the audit log, which already names
every edit.

The [list of commands](../guide/build-commands.md) says what a builder types.

### Grammar of patterns and masks

`crates/atoll-build/src/syntax.rs` reads the blocks to write (a pattern) and
the blocks to change (a mask).

```text
blocks to write  = share { "," share }
share            = [ weight "*" ] block          weight from 1 to 10000
blocks to change = part { "&" part }
part             = [ "!" ] block { "," block }
block            = name [ "[" property "=" value { "," property "=" value } "]" ]
```

A name without a namespace means `minecraft:`. A mistake is answered with the
number of the character where it is.

### Balls and columns

A ball or a column is a fill of its bounding box with a mask for the shape. So
it is one edit, one undo, and subject to the same checks.

## Saves

The claim on a branch keeps everybody else from moving its head. A change of
metadata, regions or dependencies and the archiving of the map are refused with
a conflict that names the build session, in the plan and again in the
transaction that would commit it. Otherwise the session could not be published
any more.

An open world is published every five minutes and on `/build save`. The host
holds back the next bulk edit, lets the engine write a checkpoint at a tick
boundary and makes it the next revision of the branch. It keeps this newest
checkpoint, which `.atoll/CURRENT` names, and deletes the older ones, also when
the save failed. So the folder of a session is complete at every moment, and
an open world takes its size on the disk twice, never more often. The
session goes on, and its next save continues from that revision. The edits up
to there are marked as published, so their undo survives a crash as well. A
running bulk edit is never interrupted: the save on the clock waits for the
next round, `/build save` waits for the edit. If a save fails, the builders
inside are told, and the next one has everything.

The last save starts with a note in the store that names the session and its
folder. Closing the session removes the note. If the save fails, or the process
dies during it, the note stays.

When `atoll up` stops, the host takes no more edits from the moment its loop
ends. An edit that the API admitted before and that has not started is dropped,
and its transaction is refused, so it leaves no record. Running edits, undos
and redos are cancelled and taken back. Every world is saved and closed at
once. A player whom only the engine still lists does not hold it up, because
its stop saves and disconnects them. If something else still uses a world after
30 seconds, it is saved as it is and its claim ends. Only if that fails too, it
gets the same note as after a failed last save. The log says what holds a
world: the number of handles and of listed players, or the unfinished edit that
could not be taken back.

With such a note

- the project answers `unavailable` and is not taken over by a later start,
- a change of the branch is refused and names `build.abandon`,
- `atoll up` names the project and the folder of its world when it stops, and
  does not exit with success,
- `build.abandon` gives the session up. It is a destructive operation and needs
  the confirmation of somebody with `ops.production`. It keeps the files. The
  plan names the retained `instance/world` directory or says that it is gone.
  `atoll ops import-world --from-build` locks the stopped world, copies it
  without its checkpoints and converts native regions on the copy. It refuses
  unfinished edits. The normal ZIP import then creates a separate map
  with an access policy for the importing account alone, because the policy of
  the old map is not in the files.

A claim without a note belongs to a host that was killed. The next one retires
all of them when it starts, so the metadata of those projects can be changed
again at once.

**A backup leaves out `build/`**, so it holds no working copy of a build world.
It has every published revision, the index of the edits, the claims and the
notes, because those are in the store. A save that runs beside a backup does
not touch what the backup reads. After a restore

- every project opens at its last save before the backup. What was built in an
  open world since then is lost,
- a claim that the backup carried is retired when the host starts, like that of
  a killed host,
- a session with a note still waits for `build.abandon`, but its files are gone.
  The plan says so and names no folder to recover from. This also happens to a
  project whose last save was running when the backup began. Its last work is
  lost, the revision before it is not.

A new bulk edit is refused when the world folder has reached nine tenths of the
1 GiB or the 32,768 files that a revision can hold. Undo and redo are not. The
rest is room for what is built by hand, which nothing stops.

## Regions

The map's access policy can bar an account from single protected regions. The
grant of a build session holds the regions that bar its actor. The regions are
those of the revision that is open. A new policy ends every open grant, so the
builder has to enter again.

An edit is refused if its volume shares a block with a region that bars the
builder, even if a mask would leave that block alone. An undo and a redo ask
for each changed block and display, because the policy may be newer than the
edit. Nothing is written in either case.

Somebody barred from any region has the role of a visitor for everything done
by hand. A block placed by hand updates its neighbors, and an update does not
stop at a border.

## Export

`build.export` copies an area and writes it as a Sponge v3 schematic with block
entities and displays. The file is checked by the same reader that imports it.
A custom block is saved as the plain block that shows it, and the plan says so.
Air inside the area is written as air.

## Known limits

- A save copies the whole world and reads it several times inside one tick. The
  world stands still meanwhile: 0.4 s with 64 MiB, 1.1 s with 256 MiB and 2.1 s
  with 512 MiB of files, measured with `measure_a_save` in a test build on a
  laptop that did nothing else. That is about 0.4 s for each 100 MiB, so a
  world at the limit of 1 GiB would stand still for about 4 s every five
  minutes. This last number is an extrapolation. The whole save takes longer,
  but the rest runs beside the game. On a busy disk it can take much longer.
- Blocks placed by hand and newly generated chunks can still take a world past
  the size that can be saved. The saves then fail and say so, and the world has
  to shrink before the last one.
- A single chunk can hold about 500 chests full of filled shulker boxes. With
  more than that the project cannot be saved, and the chat names the place. An
  uploaded world may hold about 60 such chests in a chunk, unless somebody with
  the grant `ops.production` uploads it. That includes an upload with
  `--from-build`.
- An error while the last save sets the published mark stops the publication.
  The project then waits for `build.abandon`, as after every failed last save.
- One world has one bulk edit at a time. Others wait.
- After an edit, map previews are not drawn again until the world is saved.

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
