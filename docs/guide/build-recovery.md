# Recover a build project

At the end, a project whose last save failed is open again, and you have what
could be saved of the lost work. You need the role **Owner** and a terminal on
the machine that runs Atoll.

If the last save of a project fails, Atoll keeps the project closed. So nobody
builds on without the lost work. When `atoll up` stops, it names these projects
and their folders. The files stay on the disk.

## Copy the lost work into a new map

Do this first. The files hold the blocks that reached the disk.

1. Find the folder. `atoll up` named it when it stopped. The review in the next
   part shows it too.
2. On the machine that runs Atoll, go into the data directory. That is
   `~/.atoll/control`, or `/var/lib/atoll/control` for the service. For the
   service, become `root` first and put `sudo -u atoll` before the next
   commands.
3. Sign in with `atoll auth login`.
4. Run this with the folder from step 1 and the ID of your network.
   `atoll ops call network.list` shows the ID.

   ```sh
   atoll ops import-world --from-build build/session/instance/world --name Recovered --scope '{"network":"net_..."}'
   ```

5. In Studio, open **Maps** and look at the new map.

The new map holds the world alone. Set its access rules, protected regions,
starts, objectives and markers again. The undo history is gone.

Only you can open the new map. To share it, use the operation
`map.access.set`. The roles **Owner** and **Administrator** may do that, a
**Builder** may not.

A world with a large edit that had not finished is refused.

## Open the project again

This gives up the work since the last save. The files stay on the disk.

1. In Studio, open **Settings**, **Developer console**, search for
   `build.abandon` and open it.
2. Fill in the map and the branch, `main` if you use no others.
3. Choose **Review change**. The review names the folder with the files.
4. Confirm.
5. In the game, type `/build open` with the name of the map.

## After you restored a backup

A backup holds no files of open projects. The review then says that the files
are gone, and only the second part helps. Every project opens at its last save
before the backup.
