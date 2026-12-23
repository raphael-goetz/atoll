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

- **Block variants.** For a block with variants, **Appearance** selects the
  default or one variant. The preview uses that variant's model, or the
  default one, and turns it by its rotation as the blockstate does: X first,
  then Y, around the center of the block. The line under the picture names
  the variant and both angles.
- **The preview as text.** A table next to the picture gives the width,
  height and depth in pixels (sixteenths of a block) and in blocks, the
  number of elements and bones, every texture with its size, and the problems
  the importer found, such as a missing texture. It reads the imported model
  that is drawn (`crates/atoll-studio/src/content/facts.rs`). A file that
  cannot be imported, for example with a texture above 8192 pixels, shows the
  reason and its place in the file instead.
- **Give it to a player** (items and blocks), described below.

The preview reads Blockbench projects (`.bbmodel`) only. It refuses a Java
model JSON and names the supported format. The format for the server is a
separate question:

| Content | `.bbmodel` | Java model `.json` |
|---|---|---|
| Item | Preview and pack | Pack only |
| Block | Preview only | Pack only |

For a block, bind the exported `.json` under **Model** and choose the project
under **Preview model** to see it. The pack compiler refuses a `.bbmodel` as
the model of a block, so the editor warns about it.

The preview is drawn by a small rasterizer in Rust
(`crates/atoll-studio/src/content/raster.rs`) onto a 2D canvas, so it needs
no GPU or JavaScript library. Drag or use the arrow keys to orbit, use the
wheel or + and − to zoom, and press 0 or **Reset view** to frame the model
again. If the browser has no 2D canvas, the page says so and the form keeps
working.

### Give it to a player

Under the preview, enter the name of an online player and an amount, then
press **Give to player**. Studio looks up the UUID with `player.resolve`,
plans and applies [`item.deliver`](../guide/publish-content.md#hand-it-to-a-player)
and shows the refusal or, from `item.delivery.get`, what the server did. The
amount cannot exceed one stack of the published item. The player gets the
published item, without the unsaved or unpublished edits on the page.

The form appears only if a running server of a group that follows an
environment (`group.content.set`) has a release with this entry. Otherwise
the editor names the missing step: save, let a group follow, publish (with a
link to the publish page) or wait for the server. The form needs the
permissions `content.write` and `network.read`. Looking up a name also needs
`players.identity`; without it, enter the player's UUID.

A block is given as the item in its **Item** field, which places the block.
No operation puts a block without an item into an inventory or the world, and
the editor says so.

### Furniture

`Furniture` in `crates/atoll-content` holds the model reference, a display
transform (`display`: translation, XYZ rotation and uniform scale up to 4),
collision and interaction boxes, seats and the rotation step (`fixed`,
`cardinal`, `sixteen_way` or `free`). The engine cannot place furniture yet
(roadmap step 38), so the pack schema installer does not add the family. A
staff member registers it once on **Kraken → Models → Register furniture
schema**, which calls `kraken.schema.register` with the content model's own
JSON Schema. The editor then says on the page that placement in game is not
available yet.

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
