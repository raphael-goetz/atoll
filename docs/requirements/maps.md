# Maps, building and 3D review

The Steps column refers to `raphael-goetz/atoll/docs/ROADMAP.md`. The crate boundaries follow `raphael-goetz/atoll/docs/architecture/crate-map.md`. The build server edits a workspace. A checkpoint freezes a revision. A release names the exact revision approved for deployment. Preview tiles are disposable.

## Build sessions and permissions

Pumpkin exposes world creation and unloading in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/server/mod.rs`. The [runtime](runtime.md) supplies the build profile and engine hooks. These checks cover what builders can do through them.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MP-001 | MUST | Builders can create void, flat, generated and imported worlds, then categorize, browse, rename, clone and archive them. | Test each origin through the in-game menu and Studio, then edit a clone and compare the original. | 26, 75, 76, 79 |
| MP-002 | MUST | Concurrent visits to a cold world share one load and wait for a ready spawn or an explicit failure. | Race two joins under successful and failed loads and count loads and teleports. | 26, 76 |
| MP-003 | MUST | Idle eviction saves a project world only after its builders and pending jobs release it, then unloads it after a configurable grace period. | Advance a virtual clock with a pending edit, release it and verify the edit after reload. | 26, 76 |
| MP-004 | MUST | A build session controls flight, damage, environmental changes, mob spawning, scheduled updates, redstone and physics independently of other worlds and games. | Toggle each setting in one project and compare behavior in a second project and a survival instance. | 26 |
| MP-005 | MUST | Every entry point enforces project, world and applicable region permissions for visiting, editing, brushes, metadata, reviews, releases and administration. | Replay denied operations through commands, menus, Studio, REST, CLI and MCP and compare world and catalog digests. | 26, 76, 77, 95 |
| MP-006 | SHOULD | Builders can allocate and reset bounded plots with independent membership, visit rights and explicit deny precedence. | Test overlapping grants and denials and verify a reset leaves adjacent plots intact. | 76 |
| MP-007 | MUST | A branch allows one writable workspace at a time and rejects metadata updates based on a stale revision. | Race workspace leases and metadata saves, then verify the losing client can refresh and retry. | 75, 77 |

## Editing and history

Pumpkin provides conditional block mutation and batched updates in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/world/mod.rs`. The editing engine in `atoll-build` owns the plan, history and recovery across batches.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MP-008 | MUST | Two-point selections support masked fill, replace, copy, cut, paste, rotate, mirror, outline and hollow operations. | Compare each result with an expected block grid spanning a chunk boundary and negative coordinates. | 76 |
| MP-009 | MUST | An edit plan binds its selection, mask, seed, physics policy and change limit to a base revision and previews the affected volume and resource estimate. | Replay a seeded preview and apply, compare changed positions and reject a stale plan. | 76 |
| MP-010 | MUST | The editor checks all affected regions, change limits and chunk and memory budgets before writing any part of an edit. | Paste across a forbidden boundary and exceed each quota separately, then assert zero writes. | 76 |
| MP-011 | MUST | Large edits compute changes off the tick thread and apply bounded batches through the runtime adapter with progress and cancellation. | Stress a fill under tick pressure, verify suspension at the configured budget and cancel midway. | 21, 76 |
| MP-012 | MUST | Each batch journals its actor, progress and old and new states for blocks, block entities and decorations durably enough to reverse interrupted work. | Interrupt at each batch boundary, restart and recover a container and a rotated display without duplication. | 76 |
| MP-013 | MUST | Undo preserves intervening edits by default and reports their positions as conflicts. | Have a second builder overwrite part of a brush stroke, restart and undo the first edit. | 76 |
| MP-014 | MUST | Completion waits for lighting, neighbor and client updates, releases chunk tickets and reports changed chunks to preview generation. | Observe a cross-chunk edit with two clients and verify lighting, invalidation and ticket counts after completion and cancellation. | 76, 78 |
| MP-015 | MUST | Sponge schematic v3 import and export preserve offsets, oriented block states, block entities and supported entities through transforms. | Round-trip a rotated and mirrored fixture with negative coordinates, stairs, containers and displays and diagnose unknown palette entries. | 75, 76 |
| MP-016 | SHOULD | Seeded brushes support surface projection, material masks, weighted patterns, empty space and layered vegetation. | Compare repeated strokes with the same seed on mixed terrain and verify excluded materials stay unchanged. | 76 |
| MP-017 | SHOULD | Builders can search heads and banners and place, rotate, recover and remove custom models by stable asset ID. | Place a model on a slab, save, reload, rotate and recover it, then verify its identity and inventory count. | 38, 76 |
| MP-018 | COULD | Builders can preview a selective region merge and explicitly resolve overlapping edits before committing it. | Merge two branches with one conflicting and one disjoint region and inspect both outcomes. | 76, 80 |

## World import and immutable revisions

Opening a Pumpkin level can convert terrain and entity files, as shown in `Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/level.rs`. The Anvil compatibility fixtures follow `Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/chunk/format/mod.rs` and `BlueMap-Minecraft/BlueMap/core/src/main/java/de/bluecolored/bluemap/core/world/mca/chunk/Chunk_26_4.java`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MP-019 | MUST | The world reader resolves dimension layouts and negative region coordinates and selects an Anvil decoder by world data version. | Import matching Java and Pumpkin worlds with negative chunk boundaries, both status field spellings and version-specific biome palettes. | 75 |
| MP-020 | MUST | Import validates archive paths, sector offsets, declared lengths, external chunks, expansion size, NBT depth and palette bounds before admitting a world. | Run malformed and oversized fixtures and verify bounded resource use, a diagnostic and an unchanged catalog. | 75 |
| MP-021 | MUST | Validation, diffing and rendering share a chunk representation that distinguishes absent, empty, corrupt and unsupported data while snapshots preserve unknown NBT fields. | Test all four states across consumers and compare unknown fields after a round trip. | 75, 78, 80 |
| MP-022 | MUST | A build checkpoint waits for verified persistence of terrain, block entities, entity regions, points of interest and world metadata before advancing its branch. | Delay and fail each save independently and confirm readers see only the previous complete revision. | 22, 75 |
| MP-023 | MUST | Each immutable manifest pins its parents, game and data versions, dimensions, indexed chunk and entity objects, metadata, pack, content registry and required runtime capabilities. | Reconstruct a revision from its manifest alone and detect a missing object or changed dependency. | 75, 77 |
| MP-024 | MUST | The map store verifies new content-addressed objects before atomically moving a branch head and reuses unchanged chunks and indexes across revisions. | Change one chunk, compare object identities and interrupt publication before and after the head update. | 9, 75 |
| MP-025 | MUST | Reclamation preserves everything reachable from branch heads, retained checkpoints, review candidates, releases and active instances. | Collect objects with one live reference of each kind, then remove the last reference and collect again. | 75, 77 |
| MP-026 | MUST | A placed model retains its placement ID, asset revision, represented item and transform through save, unload, snapshot and game deployment. | Compare the same display in a build world, restored instance and Studio preview after changing the current asset. | 38, 75, 78 |

## Metadata, review and delivery

The map contract spans steps 75–77 in `raphael-goetz/atoll/docs/ROADMAP.md`. [Kraken](cms.md) supplies versioned game schemas and the [control plane](cloud.md) allocates instances.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MP-027 | MUST | Versioned map metadata represents dimensions, player limits, bounds, oriented spawns, teams, protected regions, objectives, paths, markers and typed game fields with stable references. | Round-trip a multi-dimension arena with distinct yaw and pitch, team capacities, a polygonal region and a game-specific objective. | 75, 77 |
| MP-028 | MUST | Studio and publication apply the same game schema, reference, spawn safety, player capacity and bounds checks with field or coordinate diagnostics. | Compare both validators on fixtures with swapped teams, blocked headroom, missing spectator spawn and out-of-bounds objectives. | 66, 77, 79 |
| MP-029 | MUST | Submission freezes a candidate and gates publication on validation, review and approval of its exact manifest digest. | Request changes, resubmit an edited candidate and verify the earlier approval cannot publish it. | 77 |
| MP-030 | MUST | Validation rejects unreadable or missing required chunks, incompatible game or runtime versions, unresolved placements and unavailable assets. | Inject each fault into a candidate and verify publication stays blocked with the affected dependency named. | 75, 77 |
| MP-031 | SHOULD | Reviewers can open the same candidate in Studio and an isolated playtest instance before deciding. | Compare both manifest digests after the working branch advances and discard the playtest changes. | 77, 79 |
| MP-032 | MUST | A group allocation resolves a named release channel to a concrete revision and verifies its objects in a private world before reporting spawn readiness. | Corrupt a download, fail a restore and delay a spawn chunk, then confirm no early admission and continued availability of the prior release. | 29, 52, 77 |
| MP-033 | MUST | Promotion and rollback atomically change the release for future allocations while running matches keep their pinned worlds. | Start matches before promotion, after promotion and after rollback and inspect all three pins and source digests. | 60, 77 |

## Meshing and resource budgets

The two levels of detail draw on `BlueMap-Minecraft/BlueMap/core/src/main/java/de/bluecolored/bluemap/core/map/BmMap.java` and model rendering in `BlueMap-Minecraft/BlueMap/core/src/main/java/de/bluecolored/bluemap/core/map/hires/block/ResourceModelRenderer.java`. Tile sizes and memory limits below are provisional Atoll targets.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MP-034 | MUST | The mesher resolves vanilla resources, project overrides and generated assets in the pinned pack order, including parent models, texture variables, variants, multipart rules and rotations. | Compare baked materials and selected model parts with a fixture pack containing overrides and custom blocks. | 33, 78 |
| MP-035 | MUST | Detailed meshes use neighbor-aware culling, lighting, biome tint and separate opaque, cutout and translucent passes while preserving non-cubic geometry and supported decorations. | Review a reference gallery of stairs, fences, waterlogged blocks, glass, vegetation, heads, banners and custom displays across tile seams. | 78 |
| MP-036 | MUST | Missing models and oversized geometry produce bounded fallback output with visible diagnostics identifying the affected asset or tile. | Remove an asset and exceed the triangle limit, then verify the preview flags both faults without losing other tiles. | 78 |
| MP-037 | MUST | Each revision provides detailed textured tiles and a distant surface pyramid with shared borders, color, height, lighting and explicit missing coverage. | Compare edges at adjacent resolutions and verify a missing child never creates false terrain. | 78 |
| MP-038 | SHOULD | The provisional tile layout uses 32 × 32 blocks for detail and 256 × 256 surface samples covering 256, 512 and 1,024 blocks per side, doubling thereafter. | Benchmark this layout on sparse and dense worlds and record generation time, storage and transfer size by level. | 78 |
| MP-039 | MUST | Tile cache keys cover renderer version, settings, contributing chunks, sampled neighbors and assets so edits invalidate affected borders and ancestors only. | Change a boundary block, a texture and an annotation separately and compare rebuilt tile sets with a full render. | 78 |
| MP-040 | SHOULD | Preview generation throttles under tick pressure with provisional limits of one render worker, 512 MiB server rendering memory and 128 MiB browser geometry memory. | Benchmark concurrent bot play and browsing on declared hardware and record peak memory, tick latency, disk activity, throughput and throttling. | 30, 78, 79, 99 |

## Studio browser and comparison

The streaming reference is `BlueMap-Minecraft/BlueMap/common/webapp/src/js/map/TileManager.js`. Atoll's renderer is the Rust/WASM `atoll-mapview` crate defined in `raphael-goetz/atoll/docs/architecture/crate-map.md`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MP-041 | MUST | Studio displays the selected revision's textured terrain and decorations through wgpu on WebGPU and falls back to WebGL2 without requiring a game connection. | Render the same fixture on both backends with the game server offline and compare landmark positions and materials. | 79 |
| MP-042 | MUST | The viewer supports orbit, pan, cursor-centered zoom, top-down and free-flight controls, height clipping and revision-bound camera bookmarks. | Navigate from an overhead view to an underground room and restore the saved camera after reload. | 79 |
| MP-043 | MUST | Streaming prioritizes coarse coverage and visible detail, retains parent coverage until replacements arrive, cancels obsolete loads and bounds decoding and frame uploads. | Fly rapidly over a throttled connection and check for holes, stale tiles, queue growth and upload budget overruns. | 79 |
| MP-044 | SHOULD | The viewer starts with a provisional global ceiling of eight concurrent tile requests across all detail levels. | Trace simultaneous requests during rapid camera changes and compare frame time and load latency at alternate limits. | 79 |
| MP-045 | MUST | Final placement uses an exact block or authoritative world pick and refuses to commit coordinates inferred solely from coarse surface samples. | Select a cave below a bridge before and after detail loads and compare the accepted coordinates with world data. | 79 |
| MP-046 | MUST | Builders can place and move markers and spawns, draw regions and edit orientation, dimension, team and visibility with snapping and inline validation. | Author a two-team arena in the browser, reload it and verify the resulting game spawns and region membership. | 77, 79 |
| MP-047 | MUST | Reviewers can attach and resolve comments at revision-specific positions and share camera links subject to map permissions without changing the gameplay artifact. | Open a link with and without access, resolve a thread and compare the release digest before and after. | 79, 80 |
| MP-048 | MUST | Revision comparison skips identical chunks, normalizes palettes and separates added, removed and modified blocks from entity, metadata and pack-only changes. | Reorder a palette without changing blocks, then introduce one change of each kind and compare overlays, counts and navigation targets. | 80 |
| MP-049 | MUST | Headless thumbnail generation produces repeatable overhead and isometric images keyed by revision, assets and camera preset. | Render twice without a GPU, compare output digests and verify a texture or camera change invalidates the thumbnail. | 80 |
