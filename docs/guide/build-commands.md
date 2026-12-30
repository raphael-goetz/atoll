# Use build commands

You'll change a marked area, check the result and undo it. The tables
below also cover copying, furniture and limits.

**You need** [an open build project](building.md) and a small patch of
grass you can edit.

## Try a small edit

1. Stand on one corner and type `/build corner 1`.
2. Walk a few blocks and type `/build corner 2`.
3. Check the size with `/build area`.
4. Type `/build fill 3*stone,andesite`.
5. Check `/build history` for the edit number.
6. Type `/build undo`.

**It worked if the stone or andesite turns back into grass.**
If an edit is refused, check for [closed regions](#regions-that-are-closed-to-you)
and [size limits](#limits).

## Open a project

| Command | What it does |
| --- | --- |
| `/build list` | Lists the maps you may open. |
| `/build open Castle` | Opens a map. Add the name of a branch to open that one: `/build open Castle halloween`. |
| `/build leave` | Brings you back to the lobby. |
| `/build help` | Shows the commands in the chat. |

## Mark an area

| Command | What it does |
| --- | --- |
| `/build wand` | Gives you the tool. Left click sets corner 1, right click sets corner 2. The block does not change. |
| `/build corner 1` | Sets corner 1 where you stand. `corner 2` sets the other one. Add `x y z` for another place. |
| `/build area` | Shows what is marked. |
| `/build grow 5 up` | Moves one side out. Without a direction, all sides. |
| `/build shrink 2 north` | Moves one side in. Without a direction, all sides. |
| `/build shift 10 east` | Moves the area. Without a direction, it goes where you look. |

Directions are `north`, `south`, `east`, `west`, `up` and `down`.

## Change it

| Command | What it does |
| --- | --- |
| `/build fill stone` | Fills the area. A second word limits it: `fill stone air` changes only air. |
| `/build replace dirt stone` | Turns dirt into stone. |
| `/build outline glass` | Writes the six faces of the area. |
| `/build hollow` | Empties the inside. `hollow 2 water` keeps walls of two blocks and fills the rest with water. |
| `/build clear` | Removes all blocks, and models and texts that float in the area. |
| `/build ball 4 stone` | Writes a ball around the block you look at. The radius is 1 to 16. |
| `/build column 3 10 stone` | Writes a column with radius 3 and height 10 on that block. The height is 1 to 64. |

`ball` and `column` need no marked area. They take a last word that limits
them, as `fill` does.

## Copy and paste

| Command | What it does |
| --- | --- |
| `/build copy` | Copies the area. It remembers where you stood. |
| `/build cut` | Copies the area and removes only blocks and displays that still match the copy. |
| `/build load mynetwork:schematics/tower.schem` | Takes a schematic from the asset library as the copy. |
| `/build paste` | Writes the copy where you stand. |

Add words to `paste` to change the copy. They apply in the order you type them.

- `turn 1`, `turn 2` or `turn 3`: quarter turns clockwise
- `mirror x` or `mirror z`: mirrors it
- `noair`: leaves out its air

## Undo, save and stop

| Command | What it does |
| --- | --- |
| `/build undo` | Takes back your last edit. Add a number for an older one. |
| `/build redo` | Repeats an edit you undid. Add an edit number to choose which one. |
| `/build history` | Lists your last ten edits with their numbers. |
| `/build save` | Saves the project now, for everybody in it. |
| `/build confirm` | Starts a large edit that waits for your answer. |
| `/build cancel` | Stops a running edit and takes back what it wrote. |

Undo leaves other builders' changes in place and tells you how many places
it skipped. Redo repeats only what undo took back.

## Place items such as furniture

`/build item mynetwork:bench` gives you an item of your content. Use the item on
a block to place it. Sneak and use the piece with an empty hand to turn it. Hit
it to remove it.

A new map uses none of your content. The answer is then
`This map has no item with that key`. An **Owner** or **Administrator** adds
your content to the map with the first two steps of [Map
releases](../architecture/map-releases.md). Studio has no page for that yet.

One builder can place 500 pieces until the map is opened again. A map holds
2,000. [Placed furniture](../architecture/furniture.md) has the limits of a
single piece.

## Name the blocks to write

Separate several blocks with a comma. Each place gets one of them at random. A
number before `*` makes one more likely. Do not type spaces.

| You type | You get |
| --- | --- |
| `stone` | Stone |
| `3*stone,andesite` | Each block has a 3 in 4 chance of being stone, otherwise it is andesite |
| `oak_stairs[facing=east]` | Stairs to the east |
| `air` | Nothing |

## Name the blocks to change

A comma means "or", `!` means "not" and `&` means "and".

| You type | It changes |
| --- | --- |
| `dirt,grass_block` | Dirt and grass blocks |
| `!air` | Everything but air |
| `!stone,dirt` | Everything but stone and dirt |
| `oak_stairs[half=top]` | Oak stairs in the upper half, in any direction |
| `!air&!bedrock` | Everything but air and bedrock |

If you mistype something, the answer says at which character. The full
[grammar](../architecture/build-edits.md#grammar-of-patterns-and-masks) is in
the architecture pages.

## Regions that are closed to you

A map can have regions that you may not change. An edit that touches one is
refused as a whole, also if only a corner touches it.

In such a map you cannot build by hand at all, and the wand and `/build item`
do not work. Set the corners with `/build corner`. The commands work everywhere
else in the map.

## Limits

- The largest edit is 2,097,152 blocks in 1,024 chunks.
- A map can hold 1 GiB and 32,768 files. At nine tenths of that, commands that
  write are refused. Undo still works. **Atoll does not stop blocks that you
  place by hand.** Past the limit the project cannot be saved any more, so make
  room first.
- Eight projects can be open at the same time. Wait until one closes.
- Nobody can change the details, regions or dependencies of a map while its
  project is open, or archive it. It works again about a minute after the last
  builder has left.

## Who can see your edits

The activity history names every project you enter and every edit you make with
a command: who, where, how many blocks and how it ended. **Blocks that you
place or break by hand are not recorded.**

## Without the game

Programs can make the same edits, with `build.edit` and the other `build`
operations. See [Build projects](../api/README.md#build-projects).

## Next

- [Build in the game](building.md) explains saving and leaving a project.
- [Add a map](maps.md) lets you make an independent copy.
