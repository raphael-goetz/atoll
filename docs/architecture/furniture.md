# Placed furniture

Players place pieces of the `atoll.furniture` entries in the release that
their server runs. The entry names the item that places a piece, an optional
permission, an optional action for a use, and the shape: model, solid boxes,
clickable boxes, seats and rotation rule. Install the type once per network
with `kraken.schema.install_packs`.

[The server](../../crates/atoll-server/src/furniture.rs) reads the entries
and the display graphs of their models from the release.
[The engine adapter](../../crates/atoll-pumpkin/src/furniture/mod.rs) does
the rest.

## The record is the truth

A placed piece is one record: its ID, the entry with its exact revision and
model file, the item, the owner, the cell and height, the turn, the solid
cells and what is in progress. The records of a world are in
`atoll-furniture.json` in the world's folder, so checkpoints and backups
include them. A file that cannot be read stops the server before it takes
players, and the error names the file and what is wrong in it. It is never
replaced with an empty one.

The display, the clickable boxes and the barriers in the solid cells are made
from the records. While a piece stands, nothing else can write into its
cells: no player, piston, fluid or command.

## Every change can stop halfway

| Step | Place | Remove | Turn |
|---|---|---|---|
| 1. Record names the change | `placing` | `removing` | `turning`, with the cells before |
| 2. World | cells filled, piece shown | piece hidden | new cells filled, old ones freed |
| 3. Player | item taken, player saved | item given, player saved | nothing |
| 4. Record is final | `ready` | cells freed, record gone | `ready` |

The player is saved together with the ID of the change that was paid. After
a stop the next start looks for that ID. With it a placement stands and a
removal is complete. Without it a placement never happened and a piece that
was being removed stands again. A turn is always completed. So there is one
piece or one item, never both and never neither.

If the player cannot be saved, for example because the disk is full, the change
keeps its step and the piece keeps its cells. The server tries again every
second. Until then this player cannot start another change. A player who leaves
before the third step has changed nothing.

Terrain is saved on its own schedule and can be older or newer than the
records. When a chunk is loaded, its cells are therefore compared with them:
missing barriers are set, and barriers of pieces that are gone are taken away.
Doing this again changes nothing. The
[tests](../../crates/atoll-pumpkin/src/furniture/tests.rs) stop a server
after each step, with and without a save of the terrain in between, and start
it twice.

## What a player can do

- **Place**: use the item on the side of a block. The server checks what it
  checks for a block (game mode, spawn protection), the entry's permission,
  the [limits](#limits) and that every cell is free of blocks, pieces and
  players. The front of the
  model, which is north, faces the player, snapped to the rotation rule. One
  item is taken, except in creative mode.
- **Remove**: hit the piece. The owner can, and everybody who may break blocks
  there. The item comes back once. A full inventory keeps the piece. In
  creative mode no item comes back, as with blocks. If the item no longer
  exists, only staff can remove the piece, and nothing comes back.
- **Turn**: use the piece while sneaking with an empty hand. It turns by one
  step of its rotation rule if the new cells are free and the player may build
  in them, which also holds for the owner. A `free` rule turns by
  15 degrees, a `fixed` one not at all.
- **Use**: any other use sits the player down if the entry has seats, and runs
  the entry's `on_use` action. Actions are those of menus and pass the same
  checks, see [Menu actions](../guide/menu-actions.md). If every seat is
  taken, the player reads that, and no action runs.

A click counts only if it passes the checks for
[clickable boxes](actor-runtime.md) and no block stands between the player and
the piece. A sitting player stands up by sneaking and returns to where they
stood before, or up to two blocks higher if that place was filled in the
meantime. So does a player whose seat is removed or turned, or who leaves the
server. Only players can take a seat.

Every refused click tells the player the reason in one sentence.

## What staff can do

Both operations need the grant `furniture.manage`, which owners and
administrators have.

| Operation | Input beside the instance and its generation | Effect |
|---|---|---|
| `furniture.list` | Optional `page` | Lists the pieces in the overworld of a running server: ID, kind, block, UUID of the owner and what is in progress. A page has 200 pieces, and the answer says how many pages there are. The server writes the list a few seconds after a change |
| `furniture.remove` | `target`: `{"piece": "<id>"}` or `{"kind": "<entry>"}` | Queues the removal of one piece or of all pieces of one kind |

A person has to confirm every removal. An API token or an assistant can only
plan one. An owner who is online gets the item back, at their feet if their
inventory is full, and nothing in creative mode. For everybody else the piece is gone for good, because a player who is offline
cannot be given anything. The server log says how many pieces it removed, how
many items it returned and how many pieces it kept because of an error.

## Maps

A map keeps its furniture in `placements` of its
[metadata](map-metadata.md): the piece's ID, the entry, the model file, the
item and the transform. The entry and the item come from the content registry
that the map's dependencies pin, so a later release changes nothing in it.

- **Build worlds.** `/build item <key>` gives a builder the item, and placing,
  turning and removing work as above. A build world makes its records from the
  placements when it opens, and
  [each save](../../crates/atoll-build/src/furniture.rs) writes them back
  together with the terrain. A placed model that is no possible piece, such as
  a tilted one, stays in the map unchanged. The build world does not show it.
  The same holds for a piece whose model in the pinned registry is no longer
  the one that was placed. `/build open` names those.
- **Matches.** Every match on a published map shows the map's pieces. They are
  scenery: solid, because the terrain holds their barriers, but nobody can
  use, turn or remove them.
- **Studio.** The [map preview](map-tiles.md) draws the same placements.

An owner is not part of a map. In a build world everybody who may build can
change a piece. A map without a registry, or with one that has no furniture,
opens and saves as before.

## Limits

- A piece fills at most 64 blocks, and at most 64 filled blocks and clickable
  boxes together. Its boxes, seats and the offset of its model lie within 8
  blocks of its origin along each axis.
- A world holds 2,000 pieces, 500 of them from one owner. The pieces placed in
  one chunk have at most 512 filled blocks and clickable boxes together. A
  removal is always possible. The
  [numbers](../../crates/atoll-pumpkin/src/furniture/limits.rs) are fixed.
- A player can make 8 clicks on furniture at once and 4 more per second, and
  only 2 of their changes wait at a time. Every change writes all records of
  the world.
- Solid cells are whole blocks. On a slab the model stands on the slab, and
  the cell above it is solid as a whole. At a slanted angle a corner that
  reaches into a block makes that whole block solid, so a slim piece can block
  its neighbours.
- Pieces do not move and cannot stand on or in one another.
- One hit removes a piece. Entries cannot ask for more.
- Pieces keep the size of their model. The release check refuses another
  display scale.
- Players place furniture only in the overworld of a server with writable
  terrain. Matches show the pieces of their map, but have no seats and no
  actions. The lobby has none.
- In a build world, `/build undo` does not take back a placed piece, and
  copied areas do not contain any. Bulk edits leave the cells of a piece alone.
- Build worlds do not send the resource pack. A builder who joins from a server
  that runs the content sees the models.
- If a new release no longer has an entry, its pieces keep their cells and
  become invisible. They can still be hit, and staff can remove them by hand
  or with `furniture.remove`. The server logs how many there are.
- Entries of `atoll.furniture` version 1, which Studio could make before the
  type was built in, have no item. A release with one can be published, but
  nobody can place it. The server logs how many there are. Create the entry
  again to use it.
- If a server dies while somebody sits, that player can be at the seat after
  the restart instead of where they sat down.
- Pieces look as the entry does in the running release. The record keeps the
  revision and model of the day it was placed or last turned.
- Without the resource pack a player neither sees nor can hit a piece but still
  cannot walk through it, so others can close them in with furniture. The packs of published content are required, so this
  concerns a player only until the pack has loaded.
