# Immutable map storage

`atoll-world` owns the world-format boundary. It uses the catalog and blob pool
from `atoll-store` in the same process as the operation registry. It has no
engine dependency. File and database calls are synchronous and belong on
blocking workers, outside the simulation loop.

## Ghost House

`atoll_world::manor::generate(seed)` takes a `u64` and returns a `Platform`.
Pass it to `MapStore::stage_platform` to get an immutable native revision.
The map generator runs without a server or a resource pack. The game still
owns the clock, weather, player effects and changes to doors and lights.
The Ghost House template uses [map lighting](../../docs/architecture/distros.md#dynamic-lighting)
so changes to candles and lamps reach the players.

Run `cargo run -p atoll-world --example manor -- 26` from the workspace root.
The example prints the revision and its size and writes six PNGs under
`target/manor/26/`. The elevation looks north from the drive. The other
views show the grounds and four floors with north at the top. On the plans,
yellow marks a key, orange a lock, blue a hiding place, red a single-exit
room and green an escape. The colors are a diagram of the blocks and markers.

The 45 × 33 house sits in an 80 × 80 enclosure. Feet are at Y 60 in the
cellar, 64 in the garden and hall, 70 in the gallery and 74 in the attic.
The marker IDs are local to the revision. Numbered IDs start at 1.

| IDs | How to use them |
| --- | --- |
| `ghost_*`, `haunted_*` | Ghosts start at `ghost_1` to `ghost_3` in the attic. The house can also appear at `ghost_4` to `ghost_10` outside. The last four are in separate corners of the grounds. Twelve haunted starts and four spawns (`arrival`, `arrival_2`, `arrival_3`, `arrival_4`) fit 16 players in the hall. |
| `key_*`, `lock_*` | Choose from 33 key spots and 21 lock plates. Each plate is next to its marker, one block above foot level. |
| `exit_gate`, `exit_tunnel` | Check the matching cuboid region during escape. The gate zone is inside the bars so a runner cannot leave the map. |
| `door_*`, `candle_*`, `lantern_*`, `lamp_*` | Look up the objective with the same ID to change the fixture. The redstone lamps start unlit. |
| `sound_upstairs_*`, `sound_cellar_*`, `sound_outside_*` | Sound origins by area. |
| `lobby_camera_*` | The markers are ground references. Follow the six elevated points of the `lobby_camera` path in order to descend from the gate to the porch. |
| `hide_*`, `risk_bath`, `risk_vault` | Sheltered positions and the two rooms with only one way out. Each has a cluster of four red candles. |

Markers are clear standing positions with X and Z centered on the block.
For locks, doors and lights, floor the coordinates of the matching objective
to get the block to interact with. A door objective points to the first
lower leaf of an open pair. The other leaf is one block south for east-facing
doors and one block east for south-facing doors. Each has an upper half.

## Intake and publication

1. A trusted upload handler calls `MapStore::stage_directory` on a private,
   quiescent tree or `stage_zip` on a seekable upload. Never take a server path
   from a remote caller. A ZIP can wrap one world in a single directory.
2. The importer validates `level.dat`, the dimension layout and each region.
   The original compressed payload of each terrain, entity and POI record
   becomes one BLAKE3 object. A sparse per-region index records the slot,
   timestamp, compression and external flag. Repacking the same sectors does
   not change chunk IDs. A new compression stream can change an ID even when
   its decoded NBT is identical.
   Before Minecraft 26 the level named the generator of each dimension. The
   importer copies those settings to `data/minecraft/world_gen_settings.dat`,
   where the engine reads them, so a void or flat world keeps its surroundings
   when somebody opens it in Build. Generated platforms store a void generator
   and complete sky and block light in every chunk, which the engine keeps.
3. The manifest pins parent addresses, game and data versions, dimension paths,
   region indexes, original level and auxiliary NBT files, authored metadata,
   pack, compiled registry and required capabilities. Empty pack and registry
   pins select vanilla. A level without a game name gets an explicit
   `data-<version>` label. Matching a runtime still requires exact pins.
4. `verify` reads the object graph and checks digests before publication.
   `stage_upload(scope, &prepared)` pins the upload under an opaque ID and
   indexes its object addresses for batched verification. Applying a
   `map.import` version 2 plan returns a durable job ID. Retrying the same request
   returns the same ID. Poll `job.get` with `jobs.read` and `maps.write`.
   A committed job's `result_ref` identifies the main branch revision.
   The worker consumes the upload and its index in the transaction that
   creates the map, completes the job and writes the audit and outbox records.
   Failure or cancellation leaves the upload available for another plan.
   Abandon an upload with `discard_upload`. Discard and restage any pending
   version 1 upload that predates the verification index.
5. `MapStore::chunk` resolves a single slot with Euclidean coordinates.
   `Chunk` distinguishes absence, stored air, present data, corruption and
   unsupported formats. Consumers can inspect states, properties, biome
   sampling resolution, light and raw record payloads. The original NBT is
   authoritative. Preview and diff tools can skip unchanged index IDs.

The shared operations in `crates/atoll-ops/src/maps.rs` use the authenticated
scope, grants and transactional audit services. All writes support dry-run,
plan and apply. The plan digest includes the typed input, observed source
revision or upload and the catalog version where applicable. Delegated
workers must still have the initiating credential and project policy at
publication. A collection between verification batches invalidates the
checkpoint. Start a new import plan against the retained upload in that case.

| Operation | Capability | Inputs |
| --- | --- | --- |
| `map.create` | `maps.write` | Name, optional category, `void` or `flat` generator |
| `map.import` | `maps.write` | Name, optional category, scoped upload ID |
| `map.clone` | `maps.write` | Map, branch, new name and optional category |
| `map.rename` | `maps.write` | Map, new name and optional category |
| `map.archive` | `maps.write` | Map and desired archive state |
| `map.branch` | `maps.write` | Map, source branch and new branch name |
| `map.list` | `maps.read` | Optional `include_archived` flag |
| `map.metadata` | `maps.read` | Map and branch, returning the revision and its document |

Clones and branches share the original immutable head until a change.
Archiving retains history and prevents edits. The standalone JSON Schema is
available from `MapMetadata::schema()`. The map-local keys are stable references.
`validate` checks the gameplay document and `validate_target` checks the
frozen revision against a resolved runtime inventory, including spawn and
required terrain, placements, represented items and pinned asset bytes. The
release workflow owns gameplay-specific safety, review and approval.
See the [Studio metadata contract](../../docs/architecture/map-metadata.md)
and [map release workflow](../../docs/architecture/map-releases.md) for
revisioned edits, validation profiles, review, channel rollback and readiness.

## Reader limits and dependencies

- Single-disk ZIP32, 32,768 entries, 8 MiB central directory, 1 GiB input
  and extracted world, paths up to 32 components and 1,024 UTF-8 bytes.
  Duplicate, overlapping, escaping, encrypted and linked entries fail intake.
  Directory intake rejects symlinks, special files and Unix hard links.
- One expanded document up to 16 MiB, 64 levels and 262,144 tags. A
  chunk may hold 2,097,152 tags, about 500 chests of filled shulker boxes.
  Total expanded world data is bounded at 8 GiB. Unknown NBT never passes through a
  reserializer. The borrowed parser checks collection counts before allocating
  and retains raw spans for block entities, entities and schematic patches.
- Modern section-based Anvil data versions 2844 through 5141. Legacy root,
  `DIM-1`, `DIM1` and `dimensions/<namespace>/<path>` region layouts are
  supported. Conflicting layouts fail. A mixed save selects a decoder per
  chunk when a more specific data version is present. Both `Status` and
  `status` are accepted. Java's newer block-resolution biome palette and
  the pinned engine's coarse palette use different sample counts.
- `zip` (MIT) and `flate2` (MIT or Apache-2.0) reuse the workspace Rust
  deflate backend for ZIP, gzip and zlib. Raw records need no decoder.
  `lz4_flex` (MIT) decodes checked Java LZ4Block payloads. `xxhash-rust`
  (BSL-1.0) checks the Java XXH32 and native XXH64 checksums. `zrip-decode`
  (MIT) verifies bounded Zstandard frames in native saves. The `zrip` encoder
  writes frames for authored platforms and Build revisions.
- Only world NBT and region data are released. Player files, session locks,
  server configuration, executable datapacks and arbitrary extra files are
  excluded. Content dependencies must be supplied through the pinned bundle.

## Schematics

`chunk::schematic::Schematic` reads and writes gzip-compressed
[Sponge v3](https://github.com/SpongePowered/Schematic-Specification/blob/master/versions/schematic-3.md)
documents. Supply a resolver for full block-state strings from the selected
game registry. Import checks dimensions, varints and palette references within
a 2,097,152-sample volume budget. Export retains opaque NBT. Horizontal mirrors
and quarter turns update offsets, palette orientation, block and biome volumes,
container coordinates and simple item display poses. Supported transforms are
deliberately limited to air, stone, dirt, stairs, chests, trapped chests,
barrels and simple item displays. Unsupported transforms return a diagnostic.

## Build and runtime handoff

Acquire `open_workspace` on the selected branch. Give the engine the returned
writer generation. The branch has one writer. Every metadata update and
checkpoint must name the head the author observed. A competing save causes a
conflict, and the client must refresh before retrying. Close the lease only
after the engine has stopped writing.
After a host restart, inspect `writer_generation` and confirm that the old
engine has stopped before calling `recover_workspace` with that generation.
The compare-and-delete cannot retire a successor.

`export` materializes into a new private directory through sibling staging.
An Anvil import exports Anvil, preserving unknown fields and external streams.
A generator manifest first needs a complete engine save. The pinned engine's
read-only and copy-on-write modes require compatible native terrain and entity
regions. For an eligible Anvil source, run the engine's explicit writable
conversion into a **new private copy**. Record its successful save through
`checkpoint_writable`, export that native revision, then use it read-only or
as an immutable overlay base. Never implicitly upgrade a release. The reader's
import range is broader than the engine's conversion range.

For an overlay, call `checkpoint` with the digest returned by a successful
engine save. The store verifies `.atoll/generation`, `.atoll/CURRENT`, the
frozen tree under `.atoll/checkpoints/<digest>` and the `.atoll-base` binding.
The digest framing matches `crates/atoll-pumpkin/src/checkpoint.rs`, including
empty directories. Entire overlay regions supersede their base, including
absent slots. A zero-byte POI overlay file masks a deleted region. World
metadata in the frozen save is authoritative. A failed or discarded engine
save supplies no eligible receipt. Never ingest the mutable working tree.

Hosted Build projects write Anvil in their private working directory.
If a terrain region held chunks in the last revision, a writable checkpoint
with an empty file or an empty location table there fails. The branch keeps
its previous revision.
For a complete verified writable checkpoint, the store keeps the Java NBT
of each terrain and entity chunk in a PUMP v1 frame, as on authored platforms.
Validation, comparison, preview and the arena read those same documents.
The branch retains its gameplay metadata, including markers.
Ordinary imports still reject native files. Older PCHK revisions can still
be restored byte for byte. Open one in Build and save it to make a readable
child revision. The original remains opaque to preview and comparison.

## Reclamation

The store owner coordinates one collection across **all** blob users.
`retain` names independent checkpoint, review, release and active-instance
roots inside a caller transaction. Use unique, scope-qualified keys per owner.
The collector also follows staged uploads, all branch heads including archived maps,
parents, indexes, chunks, metadata, placements, packs and registry assets.
Review submissions, immutable publications, target binaries and live instance
pins from the release workflow are included automatically.
`collect` takes a mandatory callback for the other domains' roots and
in-flight builds. Do not pass an empty callback on a shared installation.
Choose a grace period covering non-map publication and pin active readers.
A collection invalidates outstanding staging proofs, which must be reverified
before commit. Incomplete graph traversal aborts the sweep.

## Verification

Run `cargo test -p atoll-world` for synthetic binary fixtures. To exercise a
local read-only corpus, set `ATOLL_WORLD_CORPUS` to a platform-separated list
of world directories and run
`cargo test -p atoll-world --test corpus -- --ignored --nocapture`.
Each world uses a fresh temporary store. The report contains only its ordinal,
data version, per-channel chunk counts and elapsed import and verification time.
