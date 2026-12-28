# Add a map

At the end, a new map is in your network, ready for building and for games. You
need the role **Builder**, **Administrator** or **Owner**.

1. In Studio, open **Maps**.
2. Choose **New map**.
3. Choose one of the three ways below.

## Upload a world

You need a ZIP file of one world of Minecraft Java Edition. The file
`level.dat` is at the top of the ZIP or in its only folder.

1. Choose **Upload a world**.
2. Choose the ZIP file and enter a name.
3. Choose **Import world**. Large worlds take a while. The map appears in
   **Maps** when it is ready.

Good to know:

- The world can have 1 GiB and 32,768 files after unpacking.
- Atoll leaves out files that do not belong to a world, and lists them.
- Custom items in chests and item frames become normal items.
- If the world has its generator settings, new land looks like the rest. If
  not, there is nothing around the part that exists.

If Atoll refuses the ZIP, the message names the file inside it that is wrong.

[Before uploading a map](../architecture/privacy.md#before-uploading-a-map) says
what to check when other people played in that world.

## Start empty

1. Choose **Start from a template**.
2. Choose **Flat plains** or **Empty sky** and enter a name.
3. Choose **Review map** and confirm.

## Copy a map

1. Choose **Copy a map**, then the map.
2. Enter a name for the copy.
3. Choose **Review map** and confirm.

The copy starts with the last saved version. Later changes in one do not reach
the other.

## The picture of the map

Atoll draws a picture of each new map by itself, one at a time, when the servers
have room for it. For a map with more than 1,024 chunks, choose **Make a
picture**.

## From the command line

Replace `net_...` with the ID from `atoll ops call network.list`.

```sh
atoll auth login
atoll ops import-world harbor.zip --name Harbor --scope '{"network":"net_..."}'
```

Next, [build in the game](building.md).
