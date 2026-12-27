# Build in the game

A builder opens a map of the network as a **project**, marks an area and
changes it with one command. Every such edit can be undone. This works on any
network started with `atoll up`; there is no server to add.

Studio makes pictures of new main-branch revisions up to 1,024 chunks, one at a time when players’ servers have capacity. For a larger map, choose **Make a picture**. A failed picture waits for a new revision or a manual retry.

## Get in

1. Somebody with the right to manage staff gives your account the role
   `builder` for the network.
2. Link your account to your character. Create a code while signed in to
   Studio, type it in the game and confirm with `/link confirm`. The operation
   is `build.link`. Studio has a button for it only in its staff area, which
   needs the right to observe players. A link means two things: your account
   can move that character and change its game mode, and the character acts for
   your account. Whoever plays it builds with your rights, so link only a
   character that nobody else uses. A character that was linked before links
   meant this cannot build. Create a new code and confirm again.
3. Type `/build list`, then `/build open Castle`. A name with spaces goes into
   double quotes: `/build open "Old Town"`. A second word names a branch, the
   default is `main`.

The first visit starts the world, which takes a few seconds. `/build leave`
brings you back to the lobby.

Someone who may only read the map can enter and look around while a builder is
inside. A minute after the last builder has left, visitors go back to the
lobby and the project closes.

Without a builder inside, plans, exports and edits that have not started open
at most two projects per account at a time through the API.

A host has at most eight projects open at a time. If you read that eight are
open, wait until one closes.

## When your work is saved

A save makes a new revision of the map. It happens

- every five minutes while the project is open,
- when a builder types `/build save`,
- about a minute after the last builder has left and the last edit has ended.

If the server crashes or loses power, you lose what was built since the last
of these saves, by hand and with commands. Type `/build save` after work that
you do not want to do twice. The game stands still while the world is copied,
for about 0.4 seconds with every 100 MiB of the world. At the limit of 1 GiB
that is about 4 seconds, longer if the disk is busy.

A single chunk can hold about 500 chests full of filled shulker boxes. With
more than that the project cannot be saved. The chat then names the place, and
the next save works again after you have taken some of it out. An uploaded
world may hold about 60 such chests in a chunk, unless somebody with the grant
`ops.production` uploads it.

While a project is open, nobody can change the metadata, the regions or the
dependencies of its branch, or archive the map. Such a change is refused and
names the open build session. It is possible again about a minute after the
last builder or edit, and after a crash as soon as the network runs again. A
branch or copy of the map made meanwhile holds
the last saved state, and its plan says so.

If the last save of a project fails, the project stays closed, so that nobody
builds on without the lost work. The files are kept. Somebody with the right
to change production decides with the operation `build.abandon`, which opens
the project again from its last saved revision and names the folder with the
rest. `atoll up` names such projects and their folders when it stops, and ends
with an error.

To recover blocks that reached disk, keep the stopped session's files. With
the server and your sign-in configured, run this from the data directory.
Replace the example path with the one in the `build.abandon` plan.

```sh
atoll ops import-world --from-build build/session/instance/world --name Recovered
```

The command converts older worlds on a private copy. It imports a new map
through the usual upload checks. Only the person who runs it can open the new
map, until they share it with `map.access.set`. That needs the grant
`maps.release`, which the roles `admin` and `owner` have and `builder` does
not. Nobody else can share the map for them. So have an admin run the import,
or ask an owner for a role with that grant. The files hold the
world alone. Access rules, protected regions, starts, objectives and markers
have to be set again. Edits that never reached disk and the undo history are
lost. If a chunk holds more than an upload may, somebody with the grant
`ops.production`, such as an owner, has to run the command. A world with an unfinished bulk edit is refused. Review the result
before using it.

You need not leave before the network stops. It saves every open project
first. An edit or undo that still runs then is taken back.

A [backup of the network](upgrades.md#what-a-generation-holds) holds every
saved state of a project, but not what was built in an open one since its last
save, nor the files of a project whose last save failed. After a restore each
project opens at its last save before the backup. One whose last save had
failed still needs `build.abandon`, whose plan then says that the files are
gone.

A map can hold 1 GiB and 32,768 files. At nine tenths of either, commands that
write are refused. Undo still works. Blocks that you place by hand are not
stopped, so make room before you go on.

## Commands

| Command | What it does |
| --- | --- |
| `/build wand` | Gives you the selection wand. Left click sets corner 1, right click corner 2. The block stays as it is, and the chat shows the selected size. It does not work for visitors, nor for a builder whom a [closed region](#regions-that-are-closed-to-you) keeps from building by hand: use `/build corner`. |
| `/build corner 1` or `2` | Sets a corner where you stand, or at `x y z`. |
| `/build area` | Shows the selection. |
| `/build grow 5 up` | Moves one side out. Without a direction, all sides. |
| `/build shrink 2 north` | Moves one side in. Without a direction, all sides. |
| `/build shift 10` | Moves the selection where you look, or in a direction. |
| `/build fill stone` | Writes blocks into the selection. A second word limits it: `fill stone air` changes only air. |
| `/build replace dirt stone` | Turns the first into the second. |
| `/build outline glass` | Writes the six faces of the selection. |
| `/build hollow` | Empties the inside. `hollow 2 water` keeps two layers and fills the rest with water. |
| `/build clear` | Removes blocks and displays. |
| `/build copy`, `/build cut` | Takes the selection. It remembers where you stood. |
| `/build paste` | Writes the copy at your place. Add `turn 1` to `3` for quarter turns clockwise, `mirror x` or `mirror z`, and `noair` to leave out its air. The words apply in the order you type them. |
| `/build load mynetwork:schematics/tower.schem` | Takes a schematic of the asset library as the copy. |
| `/build ball 4 stone` | Writes a ball around the block you look at. The radius is 1 to 16. |
| `/build column 3 10 stone` | Writes an upright column of radius 3 and height 10 on that block. The height is 1 to 64. |
| `/build undo`, `/build redo` | Takes back your last edit, or repeats it. Add the number of an older one. |
| `/build history` | Lists your last ten edits and their numbers. |
| `/build save` | Saves the project now, for everybody in it. |
| `/build item mynetwork:bench` | Gives you an item of the content that the map's dependencies pin. Use one that places [furniture](../architecture/furniture.md) on a block. A use while you sneak with an empty hand turns the piece, a hit removes it. A piece reaches at most 8 blocks from its origin, one builder can place 500 until the map is opened again, because a map does not keep who placed a piece, and a map holds 2,000. It does not work for builders whom a closed region keeps from building by hand. |
| `/build cancel` | Stops a running edit and takes back what it wrote, or drops one that waits. |
| `/build confirm` | Writes an edit that waits. |

Directions are `north`, `south`, `east`, `west`, `up` and `down`.

**Large edits ask first.** If an edit covers more than 32,768 blocks (a cube of
32), you see the volume, the number of changes and the chunks, and nothing
happens until `/build confirm`. The question ends after a minute and with your
next edit. The largest edit is 2,097,152 blocks in at most 1,024 chunks.

An undo leaves blocks alone that somebody changed since, and says how many.

## Blocks to write

Name a block, or several with a comma. Each place then gets one of them at
random. A number before `*` makes one more likely. There are no spaces.

| You type | You get |
| --- | --- |
| `stone` | Stone |
| `3*stone,andesite` | Three stone for each andesite |
| `oak_stairs[facing=east]` | Stairs to the east, everything else as usual |
| `air` | Nothing |

## Blocks to change

A comma means "or", `!` means "not" and `&` means "and".

| You type | It changes |
| --- | --- |
| `dirt,grass_block` | Dirt and grass blocks |
| `!air` | Everything but air |
| `!stone,dirt` | Everything but stone and dirt |
| `oak_stairs[half=top]` | Oak stairs in the upper half, in any direction |
| `!air&!bedrock` | Everything but air and bedrock |

In full:

```text
blocks to write  = share { "," share }
share            = [ weight "*" ] block          weight from 1 to 10000
blocks to change = part { "&" part }
part             = [ "!" ] block { "," block }
block            = name [ "[" property "=" value { "," property "=" value } "]" ]
```

A name without a namespace means `minecraft:`. A mistake is answered with the
number of the character where it is.

## Regions that are closed to you

A map can bar you from one of its protected regions. You can then edit
everywhere else with these commands. An edit whose area touches the region is
refused as a whole and changes nothing, also if only a corner touches it.

By hand you cannot build in such a map at all, not even far from the region.
A block placed by hand can change its neighbors, across the border too. The
wand does not work either. Set the corners with `/build corner`.

## What is on record

The audit log has an entry for every project you enter and for every edit you
make with a command: who, which project, what kind, where, how many blocks and
how it ended. **Blocks that you place or break by hand are not recorded.**

## Without the game

The same edits are operations for Studio, the command line and agents:
`build.edit`, `build.undo`, `build.redo`, `build.cancel`, `build.history`,
`build.run` for the progress and `build.export`, which saves an area as a
schematic in the asset library. Your history is the same in both places.
`build.edits` lists the edits of all builders for signed-in staff with the role
`admin`, `owner` or `duty.audit` in this network, and a map's own access list
does not hide it from them.
See the [API reference](../api/README.md#build-projects).
