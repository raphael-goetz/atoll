# Add a map

You'll have a map in Studio that you can open in Minecraft. Import a
world, start from a template or make a separate copy of a map.

**You need** the **Builder**, **Administrator** or **Owner** role.
In Studio, open **Maps** → **New map**, then follow one path below.

## Upload a world

Use a ZIP of one Minecraft Java Edition world. Put `level.dat` at the
top of the ZIP or in its only folder. If others played there, first
[check what player data the world contains](../architecture/privacy.md#before-uploading-a-map).

1. Choose **Upload a world**.
2. Select your file under **World ZIP**.
3. Check **Map name**.
4. Choose **Import world**. Keep the window open during the upload.
5. Check the list of files Atoll left out.
6. Choose **Return to maps**. The import may still be running.
   Refresh **Maps** before trying again.

If the ZIP fails a check, look for the file named in the message.
The ZIP must fit within 1 GiB both before and after unpacking, with
at most 32,768 entries. If the import fails later, check that the ZIP
holds just one Java world.

Custom items in chests and item frames become normal items. Placed
custom blocks and furniture stay in the world. If the ZIP lacks terrain
settings, you may find only air beyond the imported area.

## Start empty

1. Choose **Start from a template**.
2. Under **Template**, pick **Flat plains** or **Empty sky**.
3. Enter `Castle` in **Map name**.
4. Choose **Review map**.
5. Confirm with **Create Castle**.

Flat terrain appears when you first open the map for building.

## Copy a map

1. Choose **Copy a map**.
2. Select **Map to copy**.
3. Pick **Branch**, the version of the map you want to build from.
4. Enter a new **Map name**, such as `Castle Copy`.
5. Choose **Review map**.
6. Confirm with **Create Castle Copy**.

The copy starts with the last save on that branch. You can change
either map without changing the other.

## The picture of the map

**It worked if the new map appears by name in Maps.** Open it to look
around. A picture may take longer. Atoll draws one at a time when the
servers have room. If the main branch has more than 1,024 chunks of
terrain (sections of the world), choose **Make a picture**. Editors can
also make a picture for an archived map or remake one for an older
version that Atoll has kept. This leaves the world unchanged.

![Map toolbar with Move, Markers, Compare, Cut, Comments and Fit](../../crates/atoll-site/pictures/studio-map.webp)

**Cut** hides blocks above a chosen height in the preview. **Fit** brings the map back into view.

Hiding the inspector keeps your marker edits on the page. Save them before
leaving the map, reloading or signing out. A browser crash or an expired
session can lose changes that are still in memory.

### Show real blocks

An installation owner or administrator can turn on **Real blocks in map
pictures** in **Settings**. It starts off. The choice applies to every
network, including map cards, comparisons and the 3D view.

1. Choose **Change block textures**.
2. Choose **Minecraft on this computer** to use your own Java Edition
   client. Leave the path blank to search the launcher's usual folder on
   the computer running Atoll. If Studio is on a different computer, use
   a full path on the Atoll host. Choose the client JAR for the version
   shown in Settings.
3. If you prefer **Get them from Mojang**, read the
   [Minecraft EULA](https://www.minecraft.net/eula) and tick the box if
   you agree. An API token or AI client cannot accept it for you.
4. Choose **Review change** and confirm. Atoll redraws eligible pictures
   one at a time in the background. When you turn on real blocks, each
   card keeps its old colors until its new picture is ready. Choose
   **Show at night** in the 3D view to dim the sky.

Only signed-in staff with access to the whole map can open these pictures.
Atoll leaves the textures out of world exports and resource packs. To stop
sharing them, select **Off** and confirm. Old picture links stop working
immediately. A picture someone already saved stays on their computer.

If the Minecraft folder was missing, restore it and choose **Check again**
in Settings. Atoll will retry failed automatic pictures and keep completed
ones for the same client and game version. After an upgrade, the launcher
search looks for the version shown in Settings. If you entered a path and
the file moved or changed, choose the new file.

With a signed-in staff session, `atoll ops call map.pictures.get` shows
the source and required version. The change operation is
`map.pictures.configure`. API keys and AI clients cannot receive the
permission to manage this setting.

### Draw a private PNG

Use your own Minecraft Java client JAR and a world ZIP or a closed world
folder. This works offline even when the Studio setting is off.

```sh
atoll map picture --world harbor.zip --client client.jar --corner \
  --width 1600 --height 900 --output harbor.png
atoll map picture --world harbor.zip --client client.jar --eye 8 65.62 20 \
  --yaw 180 --pitch -10 --fov 70 --night --output entrance.png
```

The automatic camera looks in from above a corner. For an exact view,
give the eye position in blocks, including the height above the floor.
Yaw 0 looks south and 90 looks west. Positive pitch looks down. The
vertical field of view is in degrees. Daylight and 1280 × 720 are the
defaults. Use a new filename each time and keep the result private.

For a saved branch, sign in with `atoll auth login`, then stop Atoll so
the command can open the same installation. Replace `--world harbor.zip`
with `--network net_... --map map_... --branch main`. Supply `--data-dir`
if you use a different data folder. Your saved staff session must still
have permission to read the map.

The camera draws up to 1,024 detail tiles in one dimension, with at most
4,096 pixels per side and 4,194,304 pixels in total. It checks a five-minute
rendering deadline between tiles and during drawing. Glass and water show
the nearest transparent layer. Signs omit writing and banners omit patterns.
Player heads use a default skin.

## From the command line

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. Run `atoll auth login` and enter your sign-in name.
2. Run `atoll ops call network.directory`. Find your network by name
   and replace `net_...` below with its ID.
3. Use your own ZIP path and map name in this example.

   ```sh
   atoll ops import-world harbor.zip --name Harbor --scope '{"network":"net_..."}'
   ```

   Success means the map was committed. A failed job uses its diagnostic
   exit code. Cancellation exits with 5 and a polling timeout with 6.
   Check the job with `job.get` before submitting another import.

## Next

- [Build in the game](building.md) opens the map in Minecraft.
- [Use build commands](build-commands.md) shows how to copy part of the world.
