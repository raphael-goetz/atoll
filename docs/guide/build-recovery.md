# Recover a build project

You'll reopen a project after a failed save. First you'll try to rescue
any work that reached disk by importing it into a separate map.

**You need** the **Owner** role and a terminal on the machine running Atoll.

After a failed final save, Atoll keeps the project closed. Look for its
folder in the shutdown message or in the review for `build.abandon`
below. The service can restart automatically after a failure.

## Copy the lost work into a new map

Do this first. The files hold the blocks that reached the disk.

1. Find the folder. `atoll up` named it when it stopped. The review in the next
   part shows it too.
2. Start Atoll again if it stopped. The affected project stays closed.
3. On the machine that runs Atoll, go into the data directory. That is
   `~/.atoll/control`, or `/var/lib/atoll/control` for the service. For the
   service, become `root` first and put `sudo -u atoll` before the next
   commands.
4. Sign in as `owner` with `atoll auth login`. For another sign-in name, add
   `--handle` and the name.
5. Take the folder from step 1 and add `/instance/world` to it, unless it ends
   with that already. Run this with the result and the ID of your network.
   `atoll ops call network.list` shows the ID.

   ```sh
   atoll ops import-world --from-build build/session/instance/world --name Recovered --scope '{"network":"net_..."}'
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

1. In Studio, open **Settings**, **Developer console**, search for
   `build.abandon` and open it.
2. Fill in the ID of the map and the branch, `main` if you use no others. To
   find the ID, open the map in **Maps**, then **Technical details**. It is
   called **Map**.
3. Choose **Review change**. The review names the folder with the files.
4. Choose **Apply build.abandon**.
5. In the game, type `/build open` with the name of the map.

**It worked if the original map opens at the last successful save.**
Changes you rescued are on the separate map.

## After you restored a backup

A backup holds no files of open projects. The review then says that the files
are gone, and only the second part helps. Every project opens at its last save
before the backup.

## Next

- [Build in the game](building.md) explains when a project is saved.
- [Set up backups](backups.md) keeps a second copy of saved work.
