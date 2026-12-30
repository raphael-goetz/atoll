# Reviewing a map revision

Open **Maps**, select a branch, then open **Revision comparison** in Layers.
The default comparison uses the first parent. A newly imported root has no
parent. Choose a different branch to compare with its head. The symbols
over terrain follow the camera, dimension and clip height. A plus marks an
addition, a minus marks a removal and a diamond marks a replacement or
property change. Use **Go to change** and the previous and next controls to
inspect exact blocks. Use **Go to chunk** to inspect entity records or
coverage changes. The inspector remains available without GPU support.

A visible decoration blocks selection of terrain at the same depth.
Transparent pixels let you select the block behind them. At a shared edge,
the picker can refuse a hit. Try a point nearer the centre of the block.

## Reading a comparison

Call `map.compare` with `target` containing `map`, `branch` and `revision`.
An optional `base` takes the same fields for the same map. Both sides
require `maps.read` in the active scope, plus read access to the world
and its protected regions. The server verifies each pin against catalog
ancestry and limits traversal to 256 ancestors. A missing or unrelated
digest cannot select a blob in another map.

A page reads at most 64 changed region pairs. It lists at most 16 changed
chunks and compares at most 256 whose stored bytes differ: the first save in
Build stores every chunk again, and most of them have no change to list. Pass `next` as `cursor` with the same pins until it is null,
including on empty pages. Sum block counts across pages. Flags for metadata
and pack or registry changes cover the whole revision pair. A page reports
at most 32 positions per category per chunk, in section Y, Y, Z, X order.
Counts include all changed blocks in the page.

Regions match by dimension, channel and coordinates. Moving an overworld
from the root to its dimension folder leaves its blocks unchanged.
Identical region and chunk payloads bypass decoding. Palette indices and
slot timestamps have no gameplay identity. The comparison uses block names
and properties and treats Java air variants as unoccupied. A property that
one side leaves out counts as its default. A chunk that goes from absent to
empty or back is not listed, because the engine stores the surroundings that a
builder looked at and the empty entity lists of the chunks it unloads. Corrupt and unsupported data produces a
diagnostic and no inferred additions or removals. The entity flag compares
the multiset of raw NBT record payloads, including block entities. Changing
tag order inside a record may set the flag. The metadata flag covers the
gameplay document, auxiliary files, dimensions, generator, version and
runtime requirements. Per-chunk metadata covers generation status, data
version and POI records. Lighting, biome and unmodeled NBT fields remain in
the original snapshot outside the block comparison.

## Discussion and sharing

Pick a block and open **Review comments**. Plan and confirm a comment, reply
or resolution. `map.comments` requires the same read access as comparison.
`map.comment` additionally requires `maps.release` and the map-local
`review` action, matching the existing candidate review grant. An installed
policy can narrow access separately on each region. Plans pin both the
conversation version and access policy. Commits write the discussion,
receipt and audit in one transaction. Each revision holds up to 256 notes
of at most 1,024 UTF-8 bytes each. A resolved thread retains its history.
The storage key includes scope, map and revision. Branches pointing at the
same revision share the conversation. These writes leave the manifest,
release, pack and preview digests untouched.

Open camera controls and copy **Camera link**. Its route carries the scope,
map, branch, revision and bookmarked view. Opening it reads the catalog,
metadata and published preview with the recipient's credentials. Moving the
branch never overlays new annotations on a historical mesh. A historical
link needs an available preview of that revision.

## Headless previews

A [render job](map-preview-jobs.md) produces both PNGs. The library's
**Isometric previews** switch selects the angled view. Use
`GET /v1/maps/{map}/{revision}/thumbnail?preset=isometric` or the
`tiles.thumbnail` operation. The default preset is `overhead`. The registry
returns the PNG digest and a separate key covering the revision, effective
asset-dependent tile keys, renderer and camera preset. Two presets or
revisions may produce identical pixels and still have different keys.
Older reports support overhead only. Render again to add the angled view.
