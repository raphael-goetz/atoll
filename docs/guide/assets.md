# Upload models, textures and sounds

You'll add artwork or audio to your network's library. You can then use it
in an item, block, mob or sound.

**You need** files you have permission to use. A **Builder** can upload files.
Use **Developer**, **Administrator** or **Owner** to edit items. For a world
ZIP, see [Add a map](maps.md).

## Give an item a picture

1. Open or [make an item](publish-content.md#make-the-item) in **Content**.
2. Choose **Use a picture**.
3. Select a square PNG with sides from 16 to 512 pixels. Studio rounds
   intermediate sizes up to the next supported size.
4. Check the preview and wait for **Saved**.
5. [Publish the item](publish-content.md#publish-it) so players get the change.

## Give an item a model

1. Open an item in **Content**.
2. Choose **Use a model (.bbmodel or .json)**. If a model is already set,
   open the existing model field.
3. Choose **Upload a new file…** and select the file.
4. Check the suggested path, such as `custom:models/lantern.bbmodel`.
   To change it, open **File destination** and edit **Library path**.
5. Choose **Upload to library**.
6. Check the preview before [publishing](publish-content.md#publish-it).

**It worked if the saved item shows the new artwork in its preview.**
If a Java model lacks textures, upload the pictures at the paths the model
uses. A Blockbench file with embedded textures already carries its pictures.

## Upload a model on its own

To create a model for a mob, open **Content** → **New** → **More kinds** →
**Model**. Give it a name, choose or upload a Blockbench project and press
**Create model**. Select a clip on the timeline to see it move.

Choose a texture by name and pick a PNG to replace it on this model.
**Use the project’s picture** removes that replacement. If you change
projects, check for saved pictures the new file no longer uses. Remove
those before publishing so the pack can be built.

To inspect a file and add it to the library without creating a model yet,
use the model editor.

1. Open **Content** → **More actions** → **Model editor**.
2. Select your `.bbmodel` under **Blockbench project**.
3. Check how the model looks and which parts Studio found.
4. Choose **Save to library**.

## Upload a sound

1. Open **Content** → **New** → **More kinds** → **Sound**.
2. Enter a name and choose your Ogg Vorbis file under **Sound file**.
3. Choose **Create sound**. Press **Play recording** to hear the current
   volume and pitch. Press **Stop** and play again after a change. Preview
   needs a browser that can decode Ogg Vorbis and caps volume at 100%.
4. Set the hearing distance in blocks. For subtitles, enter a translation
   key from the pack. Leave it blank for no subtitle.

Under **More options**, add recordings or link another sound. Give a
recording a weight of 2 to play it twice as often as one with 1. Open a
linked sound to preview its own recordings.

## Play a sound in a place

1. In **Content**, choose **New** → **More kinds** → **Sound in a place**.
   Name it, choose a sound or add a recording, then choose a server or map.
   You can also choose the game's bell, chime, cave sounds or thunder.
   Players already have those sounds.
2. Press **Create sound in a place**. Use **Choose on the map** or enter X,
   Y and Z in blocks. Check the starting point before publishing. The
   overhead picture, when available, shows the map. The circle below it
   shows the hearing range separately.
3. Set **Radius** between 1 and 256 blocks. Use mono for a sound that fades
   with distance. **World** limits it to one dimension. **Who hears it** can
   also select a box, a biome or the whole place.
4. For a game sound, check **Longest recording**. Studio starts with a
   three-second estimate. Set it to the length at your chosen pitch so
   the sound has time to finish before it repeats.
5. Open **More options** to choose how often it plays, the volume control
   players use and the time between starts. See [Sounds](../development/sounds.md)
   for how servers and maps share these settings.

## Replace a file

1. Open **File destination** before uploading the replacement.
2. Set **Library path** to the old file's path.
3. Turn on **Replace an existing file at this path**.
4. Choose **Replace file**.

This also replaces textures embedded in a `.bbmodel`. An item tied to a
specific file version keeps it until you choose the file again. A model
that looks up a picture by path gets the replacement the next time a
release rebuilds the pack.

## File limits

| File | What to check |
| --- | --- |
| `.bbmodel` | Blockbench project with textures and animations, up to 4 MiB |
| `.json` | Java block or item model, up to 4 MiB. Upload referenced pictures too. |
| `.png` | For a standalone item or block texture use a square with power-of-two sides, such as 16, 32 or 64 pixels. |
| `.ogg` | Ogg Vorbis, mono or stereo, up to ten minutes |
| `.schem` | Sponge version 3 building for [pasting in game](build-commands.md#copy-and-paste). Upload from the terminal. |

The default limit is 32 MiB per file unless a smaller limit applies.
A network has 512 MiB including pending assets and up to 4,096 library paths.

## From the command line

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. Replace `your-sign-in-name` and run `atoll auth login --handle your-sign-in-name`.
   Without `--handle`, you sign in as `owner`.
2. Run `atoll ops call network.list`. Copy the network ID for `net_...`
   below. If you cannot list networks, ask the owner for the ID.
3. Use your own file and library path in this example.

   ```sh
   atoll ops upload lantern.bbmodel --path mynetwork:models/lantern.bbmodel --scope '{"network":"net_..."}'
   ```

Atoll guesses from the name of the file what it is for. To say it yourself, add
for example `--as item_texture`. `--replace` replaces a file. This command
cannot upload a picture for a font, because a font also needs the number of its
columns and rows. Use the operation `asset.register` for that.

[Upload files](../api/README.md#upload-files-and-manage-the-asset-library)
lists every check and the operations for programs.

## Next

- [Publish an item](publish-content.md) gives you a way to try the artwork in game.
- [Publish a mob](publish-creature.md) uses an animated Blockbench model.
