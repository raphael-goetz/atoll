# Block runtime

Step 37B runs released custom blocks in a live overworld. The pure model from
part A ([custom blocks](../development/custom-blocks.md),
`crates/atoll-content/src/blocks/chunk.rs`) decides ownership, commits and
views. The [engine adapter](../../crates/atoll-pumpkin/src/blocks/mod.rs) binds
it to Pumpkin's world writes, events and outgoing packets. The boundaries
follow [CT-026 to CT-029](../requirements/content.md) and the hook rules in
[ADR 0002](../adr/0002-pumpkin-integration.md).

## Cells and commits

Each chunk with custom cells has one sparse `BlockChunk` in the runtime. A
cell is the pair of a logical state (permanent ID, schema, properties) and its
physical carrier, an allocated vanilla block state from the world's pools.

- **Write guard (P052).** `World::block_guard` runs under the chunk write for
  every state change through `World`, only when the state changes. The runtime
  arms one planned edit per thread, validates it with `BlockChunk::prepare`,
  then writes the carrier with `set_block_state_if`. The guard re-prepares the
  edit against the same revision and commits it inside the same critical
  section, so the sidecar and the chunk never disagree. It refuses every
  other write to an owned cell: note tuning and power, instrument changes,
  neighbour and fluid updates, redstone and explosions. A refused write has
  no callbacks, drops or client sync.
- **Lock order.** Pumpkin's chunk lock comes first, the sidecar mutex second.
  Never hold the sidecar mutex while calling into Pumpkin.
- **Pistons** are cancelled when they would move an owned cell.

## Gameplay

Handlers run at the highest priority, before other plugins.

| Event | Behaviour |
| --- | --- |
| Use item on block | A held stack whose identity and schema match an item with `Block.item` places that block on the clicked face, or in the clicked cell when it is replaceable. Placement checks spawn protection (like vanilla, operators are exempt), reach, replaceability, ownership and player overlap for solid blocks, consumes one item outside creative and plays `sounds.place`. A failed placement resyncs both cells. Using an owned cell suppresses the carrier's own use and plays `sounds.interact`, unless the player sneaks with an item. |
| Block break | Pumpkin's mining path runs first: spawn protection, reach and the carrier's vanilla mining time (five times slower off the ground). The event is then always cancelled for owned cells. An active cell is removed through the same commit, then plays `sounds.break_sound` and rolls `drops` outside creative. `required_for_drops` is checked against the held item's tag. Drops split by the item's stack limit. An inert cell does not break. |
| Note play, piston extend and retract | Cancelled for owned cells. |

Hosts use `RunningEngine::set_custom_blocks` for tools and bulk edits. Each
edit uses the same commit path, without sounds or drops, and all edits of one
call reach viewers in the same tick. `placed_blocks` lists committed cells,
`give_block_item` hands a player the placing item and `dropped_items` lists
custom stacks on the ground.

## Views

A `PacketSentEvent` handler rewrites the three terrain forms for each viewer
just before framing: initial chunks (`LEVEL_CHUNK_WITH_LIGHT`), single block
updates and section updates. `crates/atoll-wire/src/blocks.rs` decodes and
re-encodes only the block-state containers. Heightmaps, biomes, block
entities and light pass through. Each cell goes through `BlockChunk::encode`
exactly once. P053 lets a current-version packet carry the replaced payload.

| Cell | Viewer with the release's base pack | Viewer without it |
| --- | --- | --- |
| Active custom block | Its allocated carrier | The block's `fallback`, or the carrier when none is declared |
| Inert cell (retired block, changed schema) | The reserved carrier (genuine vanilla path) | The carrier |
| Genuine vanilla state in a custom slot | Its reserved vanilla replacement | Unchanged |

The pack is usable when the proxy's gate reports `base_usable(release)` for the
installed release. Connections without a gate use `BlockContent::direct_pack`.

## Persistence

The sidecar `atoll-blocks.json` lives in the world tree (`atoll:block-world/v1`,
non-empty chunks only). The runtime replaces it atomically after saving
terrain and before publishing a checkpoint or final snapshot. On start it
loads the sidecar before installing the guard. With no active definitions
and no saved cells, it skips the guard. A corrupt or unknown sidecar refuses
installation and stays untouched. A retired block keeps its cells. They come
back to life when a later release restores the same ID and schema.

## Server wiring

`crates/atoll-server/src/blocks.rs` loads items and blocks from the pinned
release's `registry` artifact with `atoll_pack::compiler::release_registries`,
checks the target and installs them after the engine starts. Read-only
terrain skips installation with a warning.

## Known limits

- Clients mine at the carrier's speed. Custom hardness is not applied.
- Custom `light` is not applied. Step, hit and fall sounds are not played.
- The breaking client still predicts the carrier's own break sound.
- `Unavailable` views forward the carrier instead of holding delivery.
- A crash between checkpoints or a failed stop can leave region data newer
  than the sidecar. Pumpkin reports only the first shutdown error, so Atoll
  keeps the previous sidecar even if another save failed before terrain.
  Pairs are not reconciled on load and `prepare_rebind` is not run when a
  release changes a carrier family.
- Published read-only snapshots (lobbies, arenas) do not install blocks.
