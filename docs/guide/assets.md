# Upload models, textures, sounds and worlds

Custom items, blocks, furniture and mobs point at files: a model, its
textures, a sound. Those files live in your network's **asset library**. You
upload a file once, Atoll checks it, and from then on content refers to it by
its library path (for example `mynetwork:models/lantern.bbmodel`). Nobody
copies hashes by hand.

## What you can upload

| File | Use it as | Checked for |
| --- | --- | --- |
| `.png` | Item texture, block texture, other texture, or font sheet | A real PNG; size within 8192 pixels per side; square power-of-two frames for item and block textures; an even glyph grid for fonts |
| `.ogg` | Sound | One Ogg Vorbis stream, at most two channels, 8 to 96 kHz, at most ten minutes |
| `.json` | Java block or item model. Upload the textures it names as well | Valid model JSON within the nesting and size limits |
| `.schem` | Schematic | A readable Sponge schematic. Whether the server knows its blocks is checked when it is pasted |
| `.bbmodel` | Blockbench project | Readable by the model importer; its findings (for example a texture it cannot find) are shown before you save |

One file may be at most 32 MiB (a `.json` or `.bbmodel` 4 MiB, including
embedded textures), and a network holds up to 512 MiB of assets.
A file that fails a check is not stored, and the message says what is wrong.

A `.bbmodel` with its textures embedded is all you need to upload. Atoll
stores each embedded texture next to the model, for example
`mynetwork:textures/lantern/wood.png` for `mynetwork:models/lantern.bbmodel`,
and content that uses the model gets them without further steps.

If the library path is already taken, the upload is refused. Choose another
path, or tick **Replace an existing file at this path** (`--replace` on the
command line). Replacing a Blockbench project also replaces its embedded
textures. Content that already uses the old file keeps it until you choose the
file again. A picture that a model names by its path is different: a published
release keeps the old one, and the next release that changes an item, a block
or another entry of the resource pack takes the new one. The checks of a draft,
the review request and the publication list such files.

## In Studio

- **Item, block and furniture editors.** The model field is an asset picker.
  Pick a file from the library or use **Upload a new file** under it. Texture
  fields offer textures of the matching kind. The 3D preview loads the chosen
  model from the host.
- **Kraken → Models.** Load a `.bbmodel`, review the importer's findings, enter
  a library path and choose **Save to library**.
- **Maps → Import world.** Enter a map name and an optional category, then drop
  a ZIP of one Java world (with `level.dat` at the top or in one folder). The
  import runs as a job; the new map appears in the catalog when it finishes.
  A world that brings its generator settings goes on with its own terrain; one
  without them gets nothing around its chunks.
  Atoll refuses chunks that contain blocks and specify an unknown generation
  stage or retrogen target because regenerating them could overwrite builds.

An upload shows its real progress and size, and says **Uploaded** only after
the host has confirmed it. If an upload fails, the control shows the reason,
for example "The file is larger than the 32 MiB limit".

## From the command line

Both commands talk to a running host, like the other remote commands:

```sh
export ATOLL_SERVER=http://127.0.0.1:8080
atoll ops upload lantern.bbmodel --path mynetwork:models/lantern.bbmodel --scope '{"network":"net_..."}'
atoll ops import-world harbor.zip --name Harbor --scope '{"network":"net_..."}'
```

`upload` guesses the use from the file name; pass `--as item_texture`,
`--as font` and so on to choose another. Files are read and sent in parts of
1 MiB, so a large world needs little memory, and only a part that takes longer
than two minutes stops the upload.

## Limits worth knowing

- An upload that nobody registers expires one hour after its last part and its
  bytes are removed.
- Each session runs at most two uploads at once.
- World ZIPs may expand to at most 1 GiB and 32,768 files. Archives with
  paths that leave the world folder, links or several worlds are refused, and
  the message names the entry.
- Files that are not part of the world do not stop an import. The `.atoll/`
  folder of an Atoll workspace and files an operating system adds
  (`__MACOSX/`, `.DS_Store`, `Thumbs.db` and similar) are left out and listed.
- Custom items in chests, item frames and other places of an imported world or
  schematic become plain items. The import lists the files of a world that had
  some. Items that players or builders put into a map on your own servers stay
  as they are.
- Paths use your own namespace; `minecraft:` is reserved for the game.

Agents and scripts use the same checks through the `upload.*` and `asset.*`
operations; see the [API notes](../api/README.md#upload-files-and-manage-the-asset-library).
