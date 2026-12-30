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
terrain (sections of the world), choose **Make a picture**.

![Map toolbar with Move, Markers, Compare, Cut, Comments and Fit](../../crates/atoll-site/pictures/studio-map.webp)

**Cut** hides blocks above a chosen height in the preview. **Fit** brings the map back into view.

Hiding the inspector keeps your marker edits on the page. Save them before
leaving the map, reloading or signing out. A browser crash or an expired
session can lose changes that are still in memory.

## From the command line

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. Replace `your-sign-in-name` and run `atoll auth login --handle your-sign-in-name`.
   Without `--handle`, you sign in as `owner`.
2. Run `atoll ops call network.list`. Copy the network ID for `net_...`
   below. If you cannot list networks, ask the owner for the ID.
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
