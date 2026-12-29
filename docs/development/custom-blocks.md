# Custom blocks and the world write hook

This page covers CT-002, CT-003, CT-012, CT-026–029 and the block side of
RT-019. The [registry](../../crates/atoll-content/src/blocks/registry.rs)
and [chunk model](../../crates/atoll-content/src/blocks/chunk.rs) run without
the engine. The [block runtime](../architecture/block-runtime.md) owns physical
world writes, simulation, effects and Java packets. Keep a single release,
target and world pinned for the whole operation.

## Author and freeze

Call `Kraken::register_blocks()` for the network. The schema is `atoll.block`,
version 1. Kraken supplies the permanent `ContentId`, editable namespaced key,
schema version and revision. Install `register_items()` for loot and
`register_sounds()` for sound overrides. Both references use permanent IDs.
`atoll.sound` is a built-in schema. Do not register it by hand. A version 1
that a network registered earlier stays valid if its JSON Schema equals the
built-in one.
Here is an example of a block with its front facing north in the source model.
Replace the sample digest with the imported Java model's BLAKE3.

```json
{
  "model": {
    "path": "port:models/marker.json",
    "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "carrier": "note_block",
  "collision": "full",
  "hardness": 2.5,
  "tool": {"tag": "minecraft:pickaxes", "required_for_drops": true},
  "light": 6,
  "orientation": "facing",
  "properties": {"facing": ["north", "east", "south", "west"]},
  "variants": [
    {"when": {"facing": "north"}},
    {"when": {"facing": "east"}, "rotation": {"y": 90}},
    {"when": {"facing": "south"}, "rotation": {"y": 180}},
    {"when": {"facing": "west"}, "rotation": {"y": 270}}
  ],
  "fallback": "minecraft:stone"
}
```

In the [definition](../../crates/atoll-content/src/blocks.rs), each drop has
`item`, positive inclusive `min` and `max` counts and an independent `chance`
from 0 to 1. The optional sound IDs are `place`, `break_sound`, `hit`, `interact`,
`step` and `fall`. Light ranges from 0 to 15. Zero hardness breaks instantly.
The [placement rules](../../crates/atoll-content/src/blocks/definition.rs)
select `facing` from four horizontal directions or `axis` from X, Y and Z.
Other properties take their first authored value. Orientation `none` uses
those defaults for every property. Define one variant per full combination,
or omit properties and variants together. Variants independently inherit or
replace the model and rotation. An explicit rotation supplies both X and Y in
quarter turns in degrees, with omitted axes set to zero.

In `Kraken::submit_with`, call
[`block_content`](../../crates/atoll-kraken/src/builtin/block.rs) with the
frozen graph and approved asset bindings. It includes all block and item roots
and their dependencies. Build on a worker with [the pack compiler](../../crates/atoll-pack/README.md).
Verify the archive and retain the complete registry, manifest, allocations and
source blobs with the release. Load `PackManifest::registries` together or use
`PackHost::block_registry` for a published build. The
[operation test](../../crates/atoll-ops/tests/all/blocks.rs) follows this path
through publication and inspection.

## Select pools per world

One Java pack has one mapping for each blockstate resource. Set
`CompileOptions::world` to a stable world key (default `minecraft:overworld`)
and `pools` to a subset of `Target::carrier_pools()`. Omitted families in a
subset have zero capacity. Use a separate published build and release ID for
each different world in the same scope and target. The host pins one build
per scope, release and target. Switch the viewer's pack before crossing into
a world with different mappings. The older Java target is a compiler fixture.

Pass the same world's last successful `allocations` as `previous`. Omitted
pools inherit the previous restriction, or use target defaults on first
build. The [allocator](../../crates/atoll-content/src/carrier.rs) retains
slots for absent IDs and removed overrides. Restoring the same ID and
selector revives the reservation. New appearances use the lowest free slot
in permanent ID and selector order. A rotation-only override needs a slot
but shares the model file. Capacity errors identify the content path,
family and ID. Expand the eligible set or reduce the number of appearances.
Changing family or removing an occupied slot needs an explicit migration.
Keep the current release active on failure.

| Family | Shape and custom candidates | Genuine vanilla encoding with the pack |
| --- | --- | --- |
| `note_block` | Full cube. Exclude slot 0 and slots 950–1141. | Displaced notes use slot 0. Keep the actual note, instrument and power in simulation. |
| `mushroom` | Full cube. Preserve all-outside cap and stem states. | Each displaced six-face mask gets its own reserved note variant with the original face textures. A genuine note in that variant goes to slot 0. |
| `tripwire` | No solid collision. Only disarmed states. | The corresponding armed visual keeps the attachment, connections and power bits. |
| `slab` | Dry bottom half of petrified oak or one of four waxed cut copper slabs. | Use the matching oak or unwaxed bottom slab. Wet, top and double states keep vanilla models. |

`collision` accepts `full`, `none`, `slab` or custom local XYZ bounds in
sixteenths. For example, `{"custom":{"min":[0,0,0],"max":[16,8,16]}}` maps
exactly to a bottom slab. Reject unsupported bounds and incompatible families.
Use stone or glass as full fallbacks, air for passable blocks and a stone
slab for a bottom half. Fallbacks belong on the block itself. Older snapshots
missing collision inherit it from their family once during decoding.
The legacy `display_entity` selector remains available for pack compilation.
It cannot back a custom cell in the chunk model.

[Java state translation](../../crates/atoll-pack/src/compiler/carriers.rs)
uses stable family slots, independent of engine state numbers. The
[pin test](../../crates/atoll-pack/tests/all/carrier_pin.rs) checks the selected
states and substitutes against the vendored geometry. Compiler revision 4
introduced world and pool bindings. Rebuild older releases with the
[current compiler](../../crates/atoll-pack/README.md#custom-items) and retained inputs.
Old allocations occupying the newly reserved note range require migration.
Disable families in worlds where the adapter cannot isolate their simulation
and client prediction. Mushroom substitution also needs the note visuals.

## RT-019 conditional writes

1. On the owning simulation thread, pin the registries and capture the
   affected chunks' `BlockChunk::revision()`, physical states and inventory
   versions. Convert X and Z with Euclidean chunk coordinates and call
   `LocalBlockPos::new` with local X/Z and absolute Y. Check dimension limits.
   `get` establishes custom ownership. `active` additionally checks the ID,
   schema, complete properties and carrier against the registry. An owned
   inactive cell is inert. Deny gameplay there and retain it for recovery.
2. Resolve permissions, expected physical states, cancellation and all
   affected positions before writing. Acquire all chunk guards in a stable
   order. Call `prepare(expected_revision, edits, &registry)` once per changed
   chunk. Each `BlockEdit` gives one position and a final logical state, or
   `None` to remove custom ownership. Omit unchanged positions. Keep purely
   vanilla edits in the engine transaction. Stale, empty, duplicate, no-op
   or unresolved edits reject the batch without changing either field.
3. Use `PreparedBlocks::changes()` for the conditional physical write. Each
   change has the position and optional `before` and `after` pairs. Compare
   each old carrier with the actual block, or compare the expected vanilla
   state when there was no pair. Write the new carrier, or the intended
   ordinary state on removal. Recheck release, inventory and world versions.
   If any validation, event or write fails, abort all physical writes and
   drop every prepared batch. Resynchronize predictions. Emit no effects.
4. On success call each batch's infallible `commit()` under the same guards,
   before observers, saves, lighting, neighbors or packets see the change.
   It advances the chunk revision once and returns the committed changes.
   The adapter must supply atomic world and inventory writes across chunks,
   including durable recovery for multi-chunk changes. If that is unavailable,
   reject the affected operation. Dispatch effects once from the committed
   changes and the pinned definitions.

| Hook | Decision and result |
| --- | --- |
| Place or replace | Validate the held stack with the [item hook](custom-items.md) and resolve the intended block ID server-side. Build `LogicalBlockState` from the registered ID, schema and `placement_properties(outward_facing, clicked_axis)`. Prepare the replacement. Consume the item and apply the new light and place sound only on success. |
| Break | Check reach, hardness and the trusted tool tag against the active block. Prepare removal. Only the winning commit rolls drops from the old definition and emits its break sound. Enforce `required_for_drops`, split loot by the registered stack limit and validate each stack. Suppress carrier loot and sounds. |
| Interact | Resolve the active definition and suppress carrier use, including note tuning. A property change goes through the same prepare and commit path. For a read-only interaction recheck the same state and revision before responding. An accepted interaction may play `interact`. |
| Explosion | Collect all affected cells before writing. Prepare the final removals and replacements together. Apply the explosion's loot policy to committed removals only. |
| Piston | Compute final source and destination pairs from the original snapshot, including overwritten cells. Move complete logical properties, omit identical intermediate pairs and prepare every affected chunk. Movement alone produces no break loot. |
| Fluid or neighbor update | Let genuine vanilla blocks simulate normally. Suppress automatic carrier changes on owned cells, including waterlogging, note power/instrument changes, mushroom face growth and tripwire attachment or activation. Reject unsupported transitions. Prepare any permitted logical replacement or removal together with affected neighbors. |

Use the committed definition for hit, step and fall events. Resolve overrides
with `BlockRegistry::sound` from the same release. The engine owns lighting,
effect ordering, prediction corrections and the choice of whether an action is
allowed. Never infer ownership from a visible or physical state alone.

## Storage and delivery

Serialize `BlockChunk` with the physical chunk, world and release provenance
in one save generation. Its `atoll:blocks/v1` rows store local position,
logical ID, schema, properties and carrier. On load validate dimensions and
physical pairs before activation. Quarantine corrupt data or unknown formats
with the original bytes intact. Missing definitions and incompatible schemas
or properties survive normal save/load without behavior. At a release change
or rollback, `prepare_rebind(&registry)` returns no work or a batch of carrier
changes for compatible cells. Use the same physical transaction, without
gameplay effects. Leave unresolved rows untouched.

Wait for `PackSession::active() == Some(release)`. For every initial chunk
cell, single change and section update, call `BlockChunk::encode(position,
actual, &registry, session.base_usable(release))` **once** on the same
committed snapshot. Pass the original physical carrier or `None` outside
the catalog. Encode before deduplicating the packet palette. A vanilla
neighbor and a custom cell with identical backing can require different
outputs. Never substitute an encoded value again.

- `Unchanged` forwards the original state. `Carrier` supplies the final
  selector for `carrier_state`, including a one-hop genuine vanilla mapping.
- `Fallback` uses `BlockFallback::state()` without a pack. `Unavailable`
  holds delivery. A backing mismatch or stale binding requires reconciliation
  before retry. Refresh views after pack activation or withdrawal.

The [chunk tests](../../crates/atoll-content/tests/all/chunk.rs) compare fresh
views with clients receiving only committed single and section deltas.

## Engine

The adapter binds this model to Pumpkin. The [block runtime](../architecture/block-runtime.md)
describes the write guard (patch P052), the gameplay hooks, the per-viewer
packet rewrite (patch P053) and the world sidecar. Install a release with:

```rust
engine.install_blocks(BlockContent {
    registry: Arc::new(blocks),     // BlockRegistry of the release and world
    items: Arc::new(items),         // ItemRegistry of the same release
    states: atoll_pack::compiler::carrier_state,
    release: Some(release),         // viewers need this base pack applied
    direct_pack: false,             // true only without a pack-aware proxy
    locale: "en".into(),
})?;
```

Give the block an `item` so players can place it. Managed servers do this
automatically from the release's `registry` artifact. Inspect assignments with
the `block.allocations` operation. It lists every active appearance with its
carrier slot, the Java state that servers send and, for custom note, mushroom,
tripwire and slab slots, the reserved state that genuine vanilla blocks are
shown as. The [bot tests](../../crates/atoll-testkit/tests/all/blocks.rs) place
and mine blocks through real Java packets, check the drop, sounds and the
removal after a restart, swap releases and compare chunk, single and section
forms at section boundaries. Bots must stand outside spawn protection (16
blocks by default) unless they are operators.
