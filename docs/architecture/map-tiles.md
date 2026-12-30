# Map tiles, version 1

Step 78 renders an immutable [world snapshot](../../crates/atoll-world/src/snapshot.rs)
without starting the engine. [Map preview jobs](map-preview-jobs.md) covers
authorization, operator configuration, pressure, cancellation and retention.
[The reference decoder](../../crates/atoll-mapgen/src/wire.rs) is native Rust.
A WASM consumer can implement the layouts below without linking the server,
store or pack compiler.

## Spatial index

Read the published report before requesting bytes. Each entry supplies
`tile` (`dimension`, `level`, `x`, `z`), `key`, `blob`, `bytes` and `coverage`.
The dimension is a namespaced string supplied by the report. X increases east,
Y up and Z south. Grid coordinates are signed. Divide with floor semantics,
including west and north of zero. The origin in blocks is the grid coordinate
multiplied by the span. Compute this in wide integers before converting
camera-relative positions to floats.

| Level | Span per axis | Sampling |
| --- | ---: | --- |
| 0 | 32 blocks | Detailed quad mesh |
| 1 | 256 blocks | 1 block per sample |
| 2 | 512 blocks | 2 blocks per sample |
| 3 | 1,024 blocks | 4 blocks per sample |
| 4–16, optional | 256 × 2^(level − 1) blocks | 2^(level − 1) blocks per sample |

Missing tiles are absent. An ungenerated flat or void manifest has no saved
chunks and therefore no terrain tiles. Its thumbnail is transparent. Explicit
empty chunks get tile records. The server indexes all saved dimensions and any
additional detail tiles containing display anchors. Coverage counts core
columns only, 1,024 in detail or 65,536 on a surface. Counts for mixed samples
can overlap.

Use little-endian integers and IEEE 754 binary32 floats. There is no alignment
padding between records and no implicit compression. Reject unsupported
magic, versions, header lengths, non-finite floats, invalid indices, overflows,
truncation and trailing data. Compare the grid and level with the selected
report entry. Verify the BLAKE3 digest of the complete payload against `blob`.

## Detail payload, ATMD

| Byte offset | Type | Field |
| ---: | --- | --- |
| 0 | 4 ASCII bytes | `ATMD` |
| 4 | u16 | Version 1 |
| 6 | u16 | Header size 40 |
| 8, 12 | i32 each | Grid X, Z |
| 16, 20, 24 | u32 each | Opaque, cutout and translucent quad counts |
| 28, 30 | u16 each | Atlas width and height in pixels |
| 32 | u32 | UTF-8 material and placement metadata length M |
| 36 | u32 | RGBA8 byte count A, exactly width × height × 4 |
| 40 | M bytes | JSON array `[materials, placements]` |
| 40 + M | A bytes | Straight-alpha sRGB atlas, rows from the top, no row padding |
| 40 + M + A | 100 bytes per quad | Consecutive opaque, cutout, translucent ranges |

Each pass starts after all preceding pass counts × 100 bytes. Cap the total
at 250,000 quads, each atlas axis at 2,048 and metadata at 4 MiB. The maximum
encoded size is 45,971,560 bytes. A consumer can upload one pass at a time
and reuse an index buffer. Implicit triangles use corners `0,1,2` and `0,2,3`,
counterclockwise from outside. Compute the flat normal by crossing the first
two edges. Alpha-test cutouts and depth-sort translucent geometry at draw time.

Each quad starts with a u16 material index and a u16 placement index. The
latter is 65,535 for terrain or a zero-based index into the placement keys
sorted in ascending UTF-8 byte order. Four vertices follow immediately.

| Vertex offset | Type | Field |
| ---: | --- | --- |
| 0, 4, 8 | f32 each | Tile-local X, absolute Y, tile-local Z in blocks |
| 12, 16 | f32 each | Sprite-relative U, V, origin at top left |
| 20–22 | u8 each | RGB multiplier after biome tint, 255 is neutral |
| 23 | u8 | Sky light in bits 4–7, block light in bits 0–3 |

A material has `id` (sprite dependency digest), `rect` (pixel X, Y, width,
height), `average` (four RGBA bytes) and nullable `vanilla_path`. Atlas
rectangles exclude a one-pixel replicated gutter. For normalized UVs, use
`(rect.xy + uv * rect.zw) / atlas_size`. Apply sprite-local wrapping for
out-of-range model coordinates. A vanilla reference has a zero rectangle.
Never treat the path as a URL or extract it onto the filesystem. Each detail
tile embeds only project, generated and palette sprites. With the installation
switch on, Studio resolves the other IDs through a private atlas for the
report. This lets staff see texture detail without a local client in the
browser or a copy of the same pixels in every tile.

To match a local vanilla sprite, let `H` denote BLAKE3 with its 32-byte
binary output. Concatenate `H(PNG bytes)`, a single byte of value 1, the
UTF-8 archive path and, when present, `H(effective .png.mcmeta bytes)`.
The material ID is the lowercase hexadecimal encoding of
`H(H(concatenation))`. Use the swatch on a mismatch. For animation, use
the first scheduled frame or frame zero, indexed left-to-right by row.

The placement object is keyed by permanent placement ID. Values retain the
[world placement](../../crates/atoll-world/src/metadata.rs) including
`position`, `asset`, `revision`, represented `item` and three affine `transform`
rows. Vertex positions already include the transform, rig hierarchy and
display compensation. Draw a placement once from its anchor tile. Geometry
may extend outside that tile.

## Private sprite atlas, ATMA

The optional `atlas` field of `tiles.status` is the BLAKE3 digest of this
payload. Fetch it once per report through the [authorized map
route](map-preview-jobs.md#render-and-read-a-revision). The server collects
the client sprites referenced by faces across the map's dimensions. A
project override stays in the tile. The atlas contains no archive paths.

The header is `ATMA`, little-endian u16 version 1 and a little-endian u16
sprite count. Each entry has a 64-byte lowercase ASCII material ID, u16
width and height in little-endian order and straight-alpha RGBA8 rows
from the top. Entries are sorted by ID. Limits are 4,096 unique sprites,
128 pixels per axis per sprite and 1,048,576 pixels in total. Sprites that
do not fit keep their average color in 3D. A note in the report explains
the omission. Both card pictures still use the original textures. The browser
checks the digest and framing before upload, selects individual texels up
close and filters isolated mip levels at a distance. Picking uses the
original alpha. The palette path needs no shared atlas.

## Surface payload, ATMS

| Byte offset | Type | Field |
| ---: | --- | --- |
| 0 | 4 ASCII bytes | `ATMS` |
| 4, 6 | u16 each | Version 1, header size 20 |
| 8, 12 | i32 each | Grid X, Z |
| 16 | u8 | Level 1–16 |
| 17 | u8 | Sample stride 10 |
| 18 | u16 | Reserved zero |
| 20 | 257 × 257 samples | Rows in increasing Z, X varying fastest |

Total size is 660,510 bytes. Sample `(x,z)` starts at
`20 + 10 * (257 * z + x)`. Offsets 0–3 are straight RGBA8, 4–7 are world Y
as f32, 8 is packed light as in ATMD, and 9 is a nonzero mask.

| Bit value | Meaning |
| ---: | --- |
| 1 | Absent data |
| 2 | Saved empty column |
| 4 | Visible surface or display |
| 8 | Corrupt chunk |
| 16 | Unsupported chunk |

Use height and color only when bit 4 is present. Preserve the union of flags
through reductions. Exclude samples without visible material from height,
light and color averaging. Mixed coverage records a partial footprint.
Never fill missing children with zero-height terrain. The core is 256 × 256.
Column 256, row 256 and the final corner repeat the first samples of the
east, south and southeast neighbors. The same 2 × 2 footprint and reduction
order apply on both sides. A missing neighbor supplies absent samples.
The viewer can join mixed resolutions by matching global sample origins and
using the coarser edge for the transition.

## Rendering and reuse

1. Load blockstates, models, items and textures from the optional
   operator client and the pinned compiled pack. Read biome definitions
   from the client for climate colors. The [pack compiler](../../crates/atoll-pack/src/compiler/mod.rs)
   already merges ordered project overlays and generated carriers. The
   winning file replaces earlier layers at that path. The registry supplies
   exact rig graphs, allocation mappings and placement identity checks.
2. Resolve weighted variants deterministically from the block coordinate.
   Evaluate multipart predicates, follow model parents and texture variables,
   apply element and state rotations, UV lock and sprite animation's initial
   frame. Use rest poses for placed displays. The offline palette supplies
   original cube colors and basic cube parents. Missing or oversized models
   produce a visible magenta marker and a tile-scoped diagnostic.
3. Read the shared Anvil projection in three horizontal layers with a
   one-block apron, including diagonal neighbors for textured corners.
   Cull faces against complete opaque cubes and
   compatible translucent neighbors. Flat face lighting takes the brighter
   value in each channel from the emitting block and the exposed neighboring
   cell. As in the game, sky light is 15 above the highest section of a
   chunk that stores any, and 0 in a lower section without its own array.
   A chunk that stores none at all counts its blocks as 15 and lends its
   neighbors nothing in palette mode. With the client enabled, fill omitted
   block properties and recover missing overworld light with the platform
   light baker over at most 4 × 4 chunks. Preserve saved channels. Average
   light at exposed corners and darken corners near solid faces. Use biome
   overrides and climate maps for water, foliage and grass, with named groups
   as a fallback. Fluids have a fixed 8/9-block surface, including a
   separate water layer on waterlogged models. Entity-specific banner
   patterns, sign text, player skins, flowing-fluid simulation and animation playback
   are outside this preview. Build saves Java NBT in the same frames as
   generated platforms.
   Older PCHK revisions need a new save in Build before they can be rendered.
4. Composite surface colors top down. Reuse 32 × 32 column summaries for
   level 1, then reduce four children per parent. Both cameras use the
   overworld when present, otherwise the first available dimension.
   Palette previews are 256 × 256.
   The overhead view fits the saved extent north-up and retains transparent
   holes. The isometric view projects the same height field back to front,
   shading exposed sides and fitting the relief within a 96-pixel range.
   It shows surface relief only. Caves and overhangs require the detail viewer.
   The worker stages per-batch integer color, light and height sums at the
   selected level so the final step can merge them without loading the entire
   pyramid. With real blocks enabled, both 512 × 512 views fit the bounds
   of the actual geometry. Replay the detail tiles through the CPU rasterizer
   in batches. A checkpoint of at most 8 MiB preserves both cameras' depth,
   color and nearest transparent layer. See [map review](map-review.md)
   for keys and camera presets.
5. The [render worker](../../crates/atoll-mapgen/src/render.rs) compares
   terrain stamps with the first parent to report changed and removed
   chunks. Imported revisions report all saved terrain. Timestamps, markers
   and other annotations do not enter geometry keys. A coarse cache lookup
   covers the source objects, neighboring candidates and frozen asset set.
   After a pack change, a second lookup checks the winning files and missing
   resources used by that tile, including animation metadata. Unrelated pack
   changes can reuse the mesh without decoding its terrain. The dependency
   list is capped at 512 KiB per tile. Larger lists skip this optimization.
   On a miss the published key covers the renderer version, coordinates,
   geometry budget, data version, owned chunks, placement records, selected
   model and sprite dependencies, sampled border occlusion, mesh and column
   digests. A surface core hashes its contributing child cores. Its final
   key also covers the encoded border. A duplicated edge never feeds into
   the next coarser core. Registry or neighboring-chunk changes can require
   inspecting a candidate again while leaving its key and bytes unchanged.

The worker processes at most 32 tiles of one level per batch and checks elapsed
time between tiles. Private checkpoints refer to immutable pages of 256
lookup keys. These pages are reclaimable after completion or cancellation.
Admission reserves archive and geometry space before
loading data. Tile-local limits include 4,096 quads per model, 4,096 materials,
2,048 placements and 64 MiB of estimated retained terrain. The renderer
accepts up to 100,000 terrain chunks and 32,768 tiles in a 24 MiB private
plan. The memory budget controls admission and allocation pools. Operating
system RSS also includes the host, allocator and other services. Exceeding
the tile quad or atlas limit emits a marker and continues
with other tiles. Oversized work plans and resource pools fail the job.

## Local inspection

The [offline camera](../../crates/atoll-mapgen/src/picture.rs) draws
[private perspective pictures](../guide/maps.md#draw-a-private-png) from
the same meshes. It clips faces at the near plane and interpolates texture
coordinates and lighting with perspective correction. It takes four samples
per pixel up to 1.5 million output pixels and one above that. Night reduces
sky light independently of block light. Game-drawn details such as chests,
heads and bells use simplified geometry with the selected client sprites.

For an offline timing and size comparison, run
`cargo test -p atoll-mapgen --test render sparse_and_dense_step_costs_and_checkpoint_replay -- --nocapture`.
The fixture renders one 32-block bar and two adjoining solid sections with
the same original project texture. Each run prints elapsed time and wire
bytes by level. Times include durable staging, excluding plan creation and
the final report. The test also replays a checkpoint and checks exposed
face counts.

One isolated run of this test on a shared macOS arm64 host, using the
workspace test profile and a fresh store per case, gave the following
measurements. The fixtures have 32 and 8,192 solid blocks respectively.
The byte counts measure stored tile payloads before transport encoding.
These small samples establish a reproducible check of the layout. They
cannot predict throughput under gameplay load.

| Level | Sparse time | Sparse bytes | Dense time | Dense bytes |
| --- | ---: | ---: | ---: | ---: |
| 0 | 56 ms | 13,434 | 64 ms | 256,434 |
| 1 | 68 ms | 660,510 | 88 ms | 660,510 |
| 2 | 62 ms | 660,510 | 63 ms | 660,510 |
| 3 | 61 ms | 660,510 | 62 ms | 660,510 |

The normal test suite is offline. With private inputs and an output directory
outside the checkout, set `ATOLL_WORLD_CORPUS` to a platform-separated list
of world directories or world ZIPs, `ATOLL_VANILLA_CLIENT_JAR` to the local client and
`ATOLL_RENDER_OUT` to the destination. Run
`cargo test -p atoll-mapgen --test render render_local_corpus -- --ignored --nocapture`.
For each world the test reports the sprite count and atlas size. The first
world writes `thumbnail.png`, `isometric.png` and up to four `hires-*.atmd`
files directly there. Additional worlds use numbered subdirectories. Keep
those outputs private and out of version control.
