# Content editors in Studio

Items, blocks and furniture are Kraken entries. They use the same drafts,
reviews and releases as every other entry (see [Kraken in Studio](kraken-studio.md)).
This page covers what the typed editors add.

## An editor for a kind

A person who opens an entry sees the thing as players see it, and beside it the
few questions that matter. The code is in
`crates/atoll-studio/src/kraken/editor/`. A kind without an editor, and every
type that a network made itself, opens as the form of its type. The same form
stands behind the technical details of a kind with an editor.

To add an editor:

1. Write `kinds/<kind>.rs` with a `Kind`. Declare the module in
   [kinds.rs](../../crates/atoll-studio/src/kraken/editor/kinds.rs) and add
   its `Kind` to `KINDS`. Remove it from `WAITING` if listed there.
   [item.rs](../../crates/atoll-studio/src/kraken/editor/kinds/item.rs)
   shows how to reuse the form beside a preview.
2. `page` draws the preview (`aside.ce-preview-column`) and the controls inside
   `Fields`, which locks them for people without the right to change them. The
   page around it saves, keeps, undoes, merges and shows technical details.
3. Give every field of the type a place: `shown` (in the picture or beside it),
   `more` (under **More options**) or `technical` (only in the form). `*` is any
   list position or name, and a path includes all that is below it. The test
   `no_field_of_a_built_in_kind_is_lost` fails for a field without a place.
4. `check` finds what the type alone cannot say, such as an empty text
   (`controls::text::check`). Its sentences are for people.
5. `name` gives a place the name that it has on the page. The line at the head
   uses it: "Still missing: line 1."
6. `start` in `kinds.rs` returns a complete first version from a name. If the
   kind needs a file, another entry or a place, add the question to `needs`.
   Set the remaining defaults in `start_for`. The New dialog fills the
   answers before opening the editor.

The controls read and write one place of the document, by its JSON Pointer:

| Control | Question |
| --- | --- |
| `TextBox`, `LanguageTabs`, `Languages` | A text with styles, in one or more languages |
| `picker::EntryPicker` | Another entry, by picture and name, or a new one |
| `ActionField`, `action::ServerField` | What a click does, and where it leads |
| `PlaceList`, `place::PlaceField` | A server or a map, and the point in it |
| `Amount`, `YesNo` | How much, with words for common numbers |
| `Rows` | Things in an order, with a name for each |
| `MoreOptions`, `Group` | What people rarely need |

`Form::id(path)` is the ID of the control for a place. `controls::at` reads a
value and `Body::set` writes one as one step of undo. To change several places
in one step, build the new document and call `set("", document)`.

**Units.** Set `Amount.scale` to the number of stored units per displayed
unit. Use 20 for seconds stored as whole ticks and 2 for hearts stored as
hit points. Give `usual` and `steps` in stored units. Set `whole` to false for
fractional stored values and write `range_error` in the units people see.

**Selection.** When a list has a separate preview, pass `Rows.follow` the
selected index and a callback. Moving a row sends the new index of the
selection. Removing the selected row sends `None`. This lets the scene
timeline keep the same moment even when another track moves past it.

**References.** `references.rs` lists every place of the built-in types that
holds the ID of another entry. A test compares it with the types. Read IDs
through this table and never show one.

**Things that a save makes.** Where a person chooses a server, the document
needs a route in the network settings. Write `settle::server(group)` into the
two fields; the save finds or adds the route in the same draft.
`settle::new_entry(family, name)` stands for an entry that does not exist yet.
For a model or sound made from a library file, `settle::from_file` keeps
the chosen path and hash together until the draft has an ID for that entry.
The document holds these wishes only in the browser. A save that stops halfway
finds what it already made.

**Saving.** A document without problems saves itself. New things join the draft
that this person has open, because an entry can only refer to published content
and to its own draft. Until a save succeeds, the edits are kept in the storage
of this browser, for this account and entry (`kept.rs`). They are gone once the
entry is saved or the person discards them.

**Sentences.** No text of the host reaches the page. `refusal.rs` has the words
for its refusals; add a line there for a new one. A control turns red only after
somebody changed that place or after the host refused it (`Body::wrong`).

## Items, blocks and furniture

Open an `atoll.item`, `atoll.block` or `atoll.furniture` entry on the page
**Content**. The editor shows:

- **Checks next to each field.** Besides the JSON Schema checks, Studio runs
  the content model's own checks (`Item::analyze`, `Block::analyze` and
  `Furniture::analyze` in `crates/atoll-content`) in the browser on every edit.
  Each finding appears next to the field its JSON Pointer names and in the
  list beside the form. A draft with errors cannot be saved.
- **A live 3D preview.** It loads the model that the entry binds from the
  asset library. Choose a local file under **Preview model** to compare: it
  stays in the browser, and Studio says whether its BLAKE3 digest matches
  `model.hash`. The browser imports the file with `atoll-model`, bakes it for
  the pinned Java target and draws the result with its textures. The first
  view of a Java block model has the angle of the game's inventory: the north
  side, which is the front, on the right, the east side on the left. For
  furniture, the preview applies the display transform and draws collision
  boxes, interaction boxes and seats as labelled guides, updating as you edit
  them. A one-block floor grid gives scale.
- **Block variants.** For a block with variants, **Appearance** selects the
  default or one variant. The preview uses that variant's model, or the
  default one, and turns it by its rotation as the blockstate does: X first,
  then Y, around the center of the block. While a local file is chosen under
  **Preview model**, every appearance shows that file, turned. The line under
  the picture names the variant and both angles.
- **The preview as text.** A table next to the picture gives the width,
  height and depth in pixels (sixteenths of a block) and in blocks, the
  number of elements and bones, every texture with its size, and the problems
  the importer found, such as a missing texture. It reads the imported model
  that is drawn (`crates/atoll-studio/src/content/facts.rs`). A file that
  cannot be imported, for example with a texture above 8192 pixels, shows the
  reason and its place in the file instead.
- **Give it to a player** (items and blocks), described below.

The preview and the pack take these model files:

| Content | Blockbench project `.bbmodel` | Java model `.json` |
|---|---|---|
| Item | Preview and pack | Preview and pack |
| Block | Preview only | Preview and pack |
| Furniture | Preview and pack | Preview and pack |

For a block, choose a Java model or a square PNG. Studio registers a
`cube_all` model for a PNG and pins the picture in `textures.all`. A
`.bbmodel` works for local preview only. Export the Java block model from
Blockbench before publishing.

A Java model names its textures instead of containing them. The preview takes
them from the entry's **Textures** field first and then from the asset library,
by the rule of the pack compiler: `demo:block/crate` is the file
`demo:textures/block/crate.png`. A texture that the library does not have is
drawn as a checkerboard and named under the picture as an error: Kraken would
publish the entry, but no pack can be built, so servers keep the old release.
The game's own textures (`minecraft:`) are never in the library. They are drawn
as a checkerboard too, and the pack does not need them.

A `.bbmodel` can also take textures from the library, for an item or a rig.
The preview finds them like the pack compiler: a texture under **Textures**
replaces the embedded one with that variable, and a texture that the project
only links to is searched next to the model and under `textures/`. It loads at
most 64 of them. A local file is drawn with its embedded textures only.

For linked textures without a resource folder, the library records the
first nonempty `relative_path`, `path` or `source`, ignoring a leading `./`.
If an older library entry still lists the display name instead of the link,
register the project again with `replace` to refresh its metadata.

One Java model can have at most 2048 elements and 64 different textures in the
preview. A larger one is refused with the limit.

The importer (`crates/atoll-model/src/java.rs`) reads a model with its own
`elements`, or one of these full cubes as `parent`: `block/cube`, `cube_all`,
`cube_column`, `cube_bottom_top`, `cube_top`, `orientable`,
`orientable_with_bottom` and `orientable_vertical`. It knows no other parent,
neither of the game (such as `item/generated` or stairs) nor from your library.
The preview then refuses the model and names the parent. Such a model can still
be published. Tints, `display` and animated textures are not shown.

The preview is drawn by a small rasterizer in Rust
(`crates/atoll-studio/src/content/raster.rs`) onto a 2D canvas, so it needs
no GPU or JavaScript library. Drag or use the arrow keys to orbit, use the
wheel or + and − to zoom, and press 0 or **Reset view** to frame the model
again. If the browser has no 2D canvas, the page says so and the form keeps
working.

### Give it to a player

Under the preview, enter the name of an online player and an amount, then
press **Give to player**. Studio looks up the UUID with `player.resolve`,
plans and applies [`item.deliver`](../api/README.md#give-items-and-open-menus)
and shows the refusal or, from `item.delivery.get`, what the server did. The
amount cannot exceed one stack of the published item. The player gets the
published item, without the unsaved or unpublished edits on the page. If the
host does not answer, the form says that the item may have been given.

The form appears only if a running server of a group that follows an
environment (`group.content.set`) has a release with this entry. Otherwise
the editor names the missing step: save, let a group follow, publish (with a
link to the publish page) or wait for the server. If the host could not move
the group to the release, the editor shows the host's reason and links to the
pack check. The pack is only one of the possible reasons. With several groups,
each one has its own reason.

The form needs the permissions `content.read`, `content.write` and
`network.read`. Looking up a name also needs `players.identity`; without it,
enter the player's UUID.

A block is given as the item in its **Item** field, which places the block.
No operation puts a block without an item into an inventory or the world, and
the editor says so.

### Furniture

An `atoll.furniture` entry names the custom item that places the piece
(`item`), an optional permission node to place it, what a click does
(`on_use`, the actions a menu slot has) and the `shape`: the model, a display
transform, solid and clickable boxes, seats and the rotation rule (`fixed`,
`cardinal`, `sixteen_way` or `free`). The checks refuse a shape that a server
could not place, such as one that fills more than 64 blocks. Install the type
with the other pack schemas (`kraken.schema.install_packs`). See
[Furniture](../architecture/furniture.md) for what the server does with it.

The built-in type is version 2. An old installation can still have version 1,
which has the shape alone. Entries of version 1 stay
readable and can be released, but nobody can place them, and they cannot be
edited: rename the old entry, then create a new one with an item.

## Models and mobs

Open a model or mob entry to work on its draft beside the posed model.
The model entry lists texture slots from the project. The mob entry shows
the hitboxes and lets you change stats, ordered goals, clips and spawn
rules. **Spawn it in the game** uses the server's loaded release. Publish
the draft and check the server's release before trying the new behaviour.

**Content**, **More actions**, **Model editor**
(`/operations/kraken?screen=models`) is the workbench for rigs and the mobs that
stand on them:

- **Published mob.** Choose an `atoll.mob` entry of the network. The page reads the
  entry, its rig (`atoll.rig`) and the model from the asset library. The list
  has published entries. A mob that is only in a draft is not in it. The page
  shows the newest published revision, and a server can run an older one. A
  local file chosen at the same time takes the place of the library's model,
  so you can try a new export under the same hitboxes.
- **Blockbench project.** Choose a `.bbmodel`, or **Load generated sample** for a
  two-bone rig with a procedural texture and two clips (`nod`, `spin`). Import
  and bake findings appear with their JSON Pointer into the file, for example
  `/elements/3` for a polygon mesh. A rejected file shows every finding at
  once.
- **Bones.** The bone tree lists every bone with its cube count.
  Select one to see its UUID, parent-relative pivot, rest rotation, locators
  and its world position at the playhead.
- **Timeline.** Pick a clip, play, pause, scrub and loop. A single clip is
  posed with `Motion::Clip` and the linear easing the server uses, so a
  scrubbed frame matches the game at the same clip time. **Blend with**
  mixes a second clip by weight, interpolating the two server samples per bone.
  If the system asks for reduced motion, the clip does not run: **Next step**
  takes the place of **Play** and moves it by 100 ms per press.
- **The preview as text.** Size, elements, bones, textures with their size,
  clips with their length and the problems found.
- **Hitboxes** (mob only). Pink boxes in the pose of the timeline, and a table
  with bone, size, offset and damage factor. They are resolved by the server's
  own code. A bone or clip that the model does not have is an error, because
  no pack can be built with it.
- **Behavior** (mob only). Stats, goals in their order, drops and spawn rules,
  to read. Change them in the entry editor.
- **Preview in game.** Choose a running server that has loaded a content
  version, and a published model. **Enter IDs manually** takes the group,
  instance and generation from `instance.list` instead. Every button plans
  its operation, says what it will do and where, and applies it after
  confirmation. Until then nothing on the page can change the plan. A refusal
  is shown in the server's words. An accepted order is only queued: the
  instance log says if the server refuses it. If the answer is lost, the plan
  stays, and **Confirm** sends the same order again instead of a second one.

| Button | For | Operation |
| --- | --- | --- |
| **Spawn actor** | The rig with the content ID you enter | `actor.spawn` |
| **Play clip** | That actor, with the timeline's clip | `actor.play` |
| **Remove actor** | That actor | `actor.remove` |
| **Spawn** and the mob's key | The chosen mob entry, with health and goals | `mob.spawn` |
| **Remove every** and the mob's key | All mobs of that entry, for good | `mob.clear` |

The two mob buttons appear once a mob entry is chosen, and only with the
permission `instance.console`. Removing mobs also needs `ops.production`.

A Tern draft for an item links to the item editor once it is staged. A menu
or a mob links to the entry editor, which shows and changes every field of
the draft. The model editor has a mob only once it is published. Until then,
choose the `.bbmodel` file there to look at the model, and use **Verify** in
Tern to find a wrong bone, clip or reference.
