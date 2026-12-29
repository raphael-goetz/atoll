# Recover a build project

You'll reopen a project after a failed save. First you'll try to rescue
any work that reached disk by importing it into a separate map.

**You need** the **Owner** role and a terminal on the machine running Atoll.

After a failed final save, Atoll keeps the project closed. Look for its
folder in the shutdown message or in the review for `build.abandon`
below. The service can restart automatically after a failure.

## Copy the lost work into a new map

Do this first. The files hold the blocks that reached the disk.

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. Find the folder in the shutdown message or in the review below.
2. Start Atoll again if it stopped. The affected project stays closed.
3. Use the full path to the saved folder. The default data folder is
   `~/.atoll/control`, or `/var/lib/atoll/control` for the service. For
   the service, run the following commands as the service user by
   putting `sudo -u atoll` before each one.
4. Sign in as `owner` with `atoll auth login`. For another sign-in name, add
   `--handle` and the name.
5. Replace the example path with the folder from step 1. Add
   `/instance/world` unless it already ends that way. Replace `net_...`
   with the ID of your network.
   `atoll ops call network.list` shows the ID.

   ```sh
   atoll ops import-world --from-build "$HOME/.atoll/control/build/session/instance/world" --name Recovered --scope '{"network":"net_..."}'
   ```

6. In Studio, open **Maps** and look for **Recovered**.
7. Open the copy in Minecraft with `/build open Recovered` to check your work.

The new map holds the world alone. Set its access rules, protected regions,
starts, objectives and markers again. The undo history is gone.

Only you can open the new map. To share it, use the operation
`map.access.set`. The roles **Owner** and **Administrator** may do that, a
**Builder** may not.

A world with a large edit that had not finished is refused.

## Open the project again

> **Careful.** This reopens the original project at its last successful
> save. Check the recovered copy first. The files stay on disk.

1. Under **Maps**, open the original map.
2. Under **Technical details**, copy the ID labelled **Map**.
3. Open **Settings** → **Developer console**.
4. Search for `build.abandon` and open it.
5. Enter the map ID and the branch, usually `main`.
6. Choose **Review change**. The review names the folder with the files.
   Stop here if you still need to copy the world.
7. Choose **Apply build.abandon**.
8. In the game, type `/build open` followed by the original map name.

**It worked if the original map opens at the last successful save.**
Changes you rescued are on the separate map.

## After you restored a backup

A backup holds no files of open projects. The review then says that the files
are gone, and only the second part helps. Every project opens at its last save
before the backup.

## Next

- [Build in the game](building.md) explains when a project is saved.
- [Set up backups](backups.md) keeps a second copy of saved work.
