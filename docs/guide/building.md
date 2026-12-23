# Build in the game

A builder opens a map of the network as a **project**, marks an area and
changes it with one command. Every such edit can be undone. This works on any
network started with `atoll up`; there is no server to add.

## Get in

1. Somebody with the right to manage staff gives your account the role
   `builder` for the network.
2. Link your account to your character. Create a code while signed in to
   Studio, type it in the game and confirm with `/link confirm`. The operation
   is `build.link`. Studio has a button for it only in its staff area, which
   needs the right to observe players.
3. Type `/build list`, then `/build open Castle`. A name with spaces goes into
   double quotes: `/build open "Old Town"`. A second word names a branch, the
   default is `main`.

The first visit starts the world, which takes a few seconds. `/build leave`
brings you back to the lobby. The world is saved as a new revision of the map
about a minute after the last builder has left and the last edit has ended.
Until then other changes to that branch are refused.

Someone who may only read the map can enter and look around.

## Commands

| Command | What it does |
| --- | --- |
| `/build wand` | Gives you the selection wand. Left click sets corner 1, right click corner 2. The block stays as it is, and the chat shows the selected size. |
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
A block placed by hand can change its neighbors, across the border too.

## Without the game

The same edits are operations for Studio, the command line and agents:
`build.edit`, `build.undo`, `build.redo`, `build.cancel`, `build.history`,
`build.run` for the progress and `build.export`, which saves an area as a
schematic in the asset library. Your history is the same in both places. See
the [API reference](../api/README.md#build-projects).
