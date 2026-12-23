# Content editors in Studio

Items, blocks and furniture are Kraken entries. They use the same drafts,
reviews and releases as every other entry (see [Kraken in Studio](kraken-studio.md)).
This page covers what the typed editors add.

## Items, blocks and furniture

Open an `atoll.item`, `atoll.block` or `atoll.furniture` entry from the
explorer. Below the fields, the editor shows:

- **Checks next to each field.** Besides the JSON Schema checks, Studio runs
  the content model's own checks (`Item::analyze`, `Block::analyze` and
  `Furniture::analyze` in `crates/atoll-content`) in the browser on every edit.
  Each finding appears next to the field its JSON Pointer names and in the
  list beside the form. A draft with errors cannot be saved.
- **A live 3D preview.** Choose the definition's `.bbmodel` under
  **Preview model**. The browser imports it with `atoll-model`, bakes it for
  the pinned Java target and draws the result with embedded textures. The
  file stays in the browser. Studio compares its BLAKE3 digest with
  `model.hash` and says whether they match. For furniture, the preview
  applies the display transform and draws collision boxes, interaction
  boxes and seats as labelled guides, updating as you edit them. A one-block
  floor grid gives scale.

The preview is drawn by a small rasterizer in Rust
(`crates/atoll-studio/src/content/raster.rs`) onto a 2D canvas, so it needs
no GPU or JavaScript library. Drag or use the arrow keys to orbit, use the
wheel or + and − to zoom, and press 0 or **Reset view** to frame the model
again. If the browser has no 2D canvas, the page says so and the form keeps
working.

### Furniture

An `atoll.furniture` entry names the custom item that places the piece
(`item`), an optional permission node to place it, what a click does
(`on_use`, the actions a menu slot has) and the `shape`: the model, a display
transform, solid and clickable boxes, seats and the rotation rule (`fixed`,
`cardinal`, `sixteen_way` or `free`). The checks refuse a shape that a server
could not place, such as one that fills more than 64 blocks. Install the type
with the other pack schemas (`kraken.schema.install_packs`). See
[Furniture](../architecture/furniture.md) for what the server does with it.

Until step 38, Studio registered a version 1 of this schema by hand, with the
shape alone. The built-in type is version 2. Entries of version 1 stay
readable, but they cannot be released. Create them again with an item.

## Models and mobs

**Kraken → Models** (`/operations/kraken?screen=models`) is the workbench
for rigs:

- **Upload.** Choose a `.bbmodel`, or **Load generated sample** for a
  two-bone rig with a procedural texture and two clips (`nod`, `spin`). Import and bake findings appear with
  their JSON Pointer into the file, for example `/elements/3` for a polygon
  mesh. A rejected file shows every finding at once.
- **Rig inspector.** The bone tree lists every bone with its cube count.
  Select one to see its UUID, parent-relative pivot, rest rotation, locators
  and its world position at the playhead.
- **Timeline.** Pick a clip, play, pause, scrub and loop. A single clip is
  posed with `Motion::Clip` and the linear easing the server uses, so a
  scrubbed frame matches the game at the same clip time. **Blend with**
  mixes a second clip by weight, interpolating the two server samples per bone.
- **Preview in game.** Enter a running development instance (group,
  instance and generation from `instance.list`), a published release and the
  rig's content ID, then **Spawn actor**. Studio plans `actor.spawn`, shows
  the plan and applies it after confirmation. **Play clip** sends the
  timeline's clip through `actor.play`, and **Remove actor** cleans up.

A Tern draft for an item links to the item editor once it is staged.
