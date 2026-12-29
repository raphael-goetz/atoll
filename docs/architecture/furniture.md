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
replaced with an empty one. If two pieces still claim the same solid cell
after recovery, startup stops and the file stays unchanged. Resolve the
overlap before restarting.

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

The player is saved together with the ID of the change that was paid. After a
stop the next start looks for that ID. With it a placement stands and a
removal is complete. Without it a placement never happened and a piece that
was being removed stands again. A turn is always completed. So between a piece
and the item in its player's own inventory there is one of the two, never both
and never neither. An item that came out of a chest or off the ground, or went
there, is outside this promise, see [Limits](#limits).

The player's file is written beside the old one, synced and then renamed, so a
stop leaves the old file or the new one. If a file cannot be read all the
same, nobody can say whether its player paid. The change then keeps its step
and the piece its cells, and the server looks again every minute. Put the file
back from a backup, or remove it: a player without a file has not paid.

If the player cannot be saved, for example because the disk is full, the
change keeps its step and the piece keeps its cells. The server tries again
every second while the player is online. Until then this player cannot start
another change. A player who leaves before the third step has changed nothing.

Terrain is saved on its own schedule and can be older or newer than the
records. When a chunk is loaded, its cells are therefore compared with them:
missing barriers are set, and barriers of pieces that are gone are taken away.
Doing this again changes nothing.

For that the records also list the cells that were freed since the terrain was
saved last, and every change writes this list. Once 1,024 cells are on it, the
server saves the terrain of their chunks, beside the tick and beside other
changes, and drops them. If the disk cannot keep up and 8,192 are waiting,
players can only remove pieces until the save is done. Cells in chunks that
are not loaded stay on the list until somebody loads the chunk. The
[tests](../../crates/atoll-pumpkin/src/furniture/tests.rs) stop a server after
each step, with and without a save of the terrain in between, and start it
twice.

A [world checkpoint](backups.md#how-current-a-world-in-a-backup-is)
waits for a change in progress and keeps the next one out while it copies. It
can still hold a change whose player could not be saved. A server restored from
it settles that change at its start like any other.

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
  exists, only staff can remove the piece, or a creative player who may build
  there, and nothing comes back.
- **Turn**: use the piece while sneaking with an empty hand. It turns by one
  step of its rotation rule if the new cells are free. The player, also the
  owner, needs the right to build in every block that the solid boxes newly
  reach. A `free` rule turns by 15 degrees, a `fixed` one not at all. A client
  reports one press up to four times, so further uses of the same piece within
  a quarter of a second do not count.
- **Use**: any other use sits the player down if the entry has seats, and runs
  the entry's `on_use` action. Actions are those of menus and pass the same
  checks, see [Menu actions](../guide/menu-actions.md). If every seat is
  taken, the player reads that, and no action runs. The same holds if a block
  fills every free seat or stands between it and the player.

A click counts only if it passes the checks for [clickable
boxes](actor-runtime.md) and no block stands between the player and the piece.
A sitting player stands up by sneaking and returns to where they stood before,
or up to two blocks higher if that place was filled in the meantime. So does a
player whose seat is removed or turned, or who leaves the server. Only players
can sit down with a click. An operator can still put a mob on a seat with
`/ride`; such a mob is not saved with the world.

If the furniture itself refuses a click, the player reads the reason in one
sentence. Nothing is said about

- a click from out of reach, past the piece, by a spectator or by a dead
  player,
- a placement that the item's own permission or cooldown refuses,
- an `on_use` action that the player has no permission for,
- a use of a piece whose entry is no longer in the release.

## What staff can do

Both operations need the grant `furniture.manage`, which owners and
administrators have.

| Operation | Input beside the instance and its generation | Effect |
|---|---|---|
| `furniture.list` | Optional `page` | Lists the pieces in the overworld of a running server: ID, kind, block, UUID of the owner and what is in progress. A page has 200 pieces, and the answer says how many pages there are. The server writes the list a few seconds after a change |
| `furniture.remove` | `target`: `{"piece": "<id>"}` or `{"kind": "<entry>"}` | Queues the removal of one piece or of all pieces of one kind. The plan cannot say how many pieces a kind has; look with `furniture.list` first |

A removal is final, so a person who also has `ops.production` has to confirm
it. By default that is an owner of the network; administrators plan one and
ask an owner to confirm it with `plan.approve`. An API token or an assistant
cannot apply one without that.

The player who owns the piece gets the item back if they are on this server
and not in creative mode, in whatever dimension they are. If their inventory
is full or they are dead or respawning, the piece stays. Retry the removal
once they can receive the item. For everybody else the
piece is gone for good, because a player on another server or offline cannot
be given anything. If the item no longer exists, nobody gets one. The server
log says how many pieces it removed, how many items it returned and how many
pieces it kept, and names the reason for each of those.

## Maps

A map keeps its furniture in `placements` of its
[metadata](map-metadata.md): the piece's ID, the entry, the model file, the
item and the transform. The entry and the item come from the content registry
that the map's dependencies pin, so a later release changes nothing in it.

- **Build worlds.** `/build item <key>` gives a builder the item, and placing,
  turning and removing work as above. Whoever may edit the whole map may also
  place furniture that needs a permission on a server. `map.metadata.update`
  asks the same for a new piece. Older packs do not say which furniture needs
  a permission. They still show existing pieces. Rebuild and pin a new pack to
  place more.
  A build world makes its records from the
  placements when it opens, and
  [each save](../../crates/atoll-build/src/furniture.rs) writes them back
  together with the terrain. A placed model that is no possible piece, such as
  a tilted one, stays in the map unchanged. The build world does not show it.
  The same holds for a piece whose model in the pinned registry is no longer
  the one that was placed. `/build open` names those.
- **Matches.** A release accepts only overworld furniture with the pinned
  item, model and a transform that a match can restore. A refusal names the
  piece and the reason. Pieces keep their Build IDs. A map that was published
  before this check still starts. Its server leaves out what it cannot show
  and names each such piece in its log (`instance.logs`). If other matches use all available actors, a piece waits for a slot.
  The pieces are scenery. Nobody can use, turn or remove them.
- **Studio.** The [map preview](map-tiles.md) can also draw standalone rigs
  and transforms in drafts that cannot be released for a match.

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
  the cell above it is solid as a whole.
- At a slanted angle the solid cells are those of the nearest quarter turn.
  Halfway, at 45, 135, 225 and 315 degrees, it is the next one
  counterclockwise from above. A corner of the model can then hang over a
  block that is not solid, and other blocks can stand in it. Such a corner can
  be clicked only if the entry has a clickable box there. The right to build
  is asked for every block that the solid boxes reach at the exact angle.
- An item from a chest or the ground is saved with the terrain, not with the
  player. If a server dies before the next save of the terrain, a piece can
  stand and its item lie in the chest again, or an item that was put into a
  chest just before a placement can be gone.
- After a power loss the file of a player can be older than their last logout.
  Files of furniture changes are synced, all others are not.
- Pieces do not move and cannot stand on or in one another.
- One hit removes a piece. Entries cannot ask for more.
- Pieces keep the size of their model. The release check refuses another
  display scale.
- Players place furniture only in the overworld of a server with writable
  terrain. Matches show the pieces of their map, but have no seats and no
  actions. The lobby has none.
- In a build world, `/build undo` does not take back a placed piece. A copied
  area has air where a piece is solid, because a copy cannot hold the piece.
  Bulk edits leave the cells of a piece alone.
- Build worlds do not send the resource pack. A builder who joins from a server
  that runs the content sees the models.
- If a new release no longer has an entry, its pieces keep their cells and
  become invisible. They can still be hit, and staff can remove them by hand
  or with `furniture.remove`. The server logs how many there are. The same
  holds for every piece of a server that runs without a release.
- A review warns about two entries that are valid but hard to use: one with a
  solid box that starts below 0, which can never stand on a block, and one
  whose item also places a block, which then nobody can place.
- Entries of `atoll.furniture` version 1, which Studio could make before the
  type was built in, have no item. A release with one can be published, but
  nobody can place it. The server logs how many there are. Such an entry
  cannot be edited either: rename it first, because a key belongs to one
  entry, and then create a new one with an item.
- If a server dies while somebody sits, that player can be at the seat after
  the restart instead of where they sat down.
- Pieces look as the entry does in the running release. The record keeps the
  revision and model of the day it was placed or last turned.
- Without the resource pack a player neither sees nor can hit a piece but still
  cannot walk through it, so others can close them in with furniture. The packs of published content are required, so this
  concerns a player only until the pack has loaded.
- Removing a kind with hundreds of pieces takes a save of the owner and two of
  the records for each piece. Other changes wait, and a checkpoint that falls
  into it can hold up the server's tick.
- The audit log names the instance of a `furniture.remove`, not the piece or
  kind. The plan and the server log do.
- An `on_use` that emits a game event never runs: matches have no uses, and
  other servers run no game.
- Nobody has measured yet what a client does with thousands of clickable boxes
  in view. The limit per chunk is a careful guess.
- Placing looks for players in the way, not for mobs, and not at the world
  border.
