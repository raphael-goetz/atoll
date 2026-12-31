# Update Atoll

You'll run the new version against your existing network and check a world
and a game before players return.

**You need** a maintenance window, a [working backup](backups.md), its
recovery key and a new archive for your platform. Everyone disconnects.

> **Careful.** Atoll is pre-alpha. Starting a new version can change both
> the data and the backup folder. Read the [release notes](release-notes.md)
> before starting it.

<a id="upgrade"></a>
## Steps

1. [Build and check the archive](installation.md#build-an-archive-from-source).
   Unpack it in a new folder. Keep the old archive and your current settings.
2. Let running rounds finish. A round cut short by shutdown may have no result.
3. Keep players out during the update. Save any open build projects.
4. Under **Settings** → **This installation**, choose **Back up now**.
5. Choose **Request backup**. Wait until **Last backup** shows the new time.
6. Stop Atoll with Ctrl-C and wait for it to exit. With systemd, run
   `sudo systemctl stop atoll.service`. If a server fails or needs a forced
   stop during shutdown, `atoll up` exits with an error. Check the instance
   history and the last world save before continuing.
7. Copy the whole backup folder, including its deletion list, to a safe
   place while Atoll is stopped.
8. [Verify the copy](restore.md#check-the-backup) with the recovery key
   and the new program. Check the age of the [world saves](backups.md#what-you-can-lose).
9. Start the new version using the same data folder. Choose the method below.

| Installation | What to do |
| --- | --- |
| Unpacked archive | Run `./atoll up` in the new folder with your original options. Keep remote access closed while you check. |
| systemd | As root in the new folder, repeat [steps 2 and 5](installation.md#install-as-a-systemd-service) to replace programs and services. Keep your settings. Run `systemctl start atoll.service`. |

If Atoll asks you to create an owner, stop and check the data folder.
Wait for `Atoll is ready`. Check the installed program with `atoll --version`
or `./atoll --version` in the archive. Reload Studio in each open browser.

**It worked if the new revision runs, you can sign in with your existing
account and you recognize your world and game.** You can now let players
back in.

If you have other machines, read [Before an irreversible upgrade](../architecture/store-versions.md#before-an-irreversible-upgrade)
before step 1. Back up remote worlds separately. Update the machine with
Studio first, then the others. Until a machine is updated, players on its
servers cannot type the commands of parts, such as `/quests`.

## Go back

This version changes how Atoll handles deleted player data. Never give a
version that can't replay deletions the backup folder or restored data,
even for a copy taken before the update.

1. Stop Atoll and keep the installation private.
2. Check [store compatibility](../architecture/store-versions.md). If a
   compatible release is available, [restore](restore.md) into a new folder
   with that release. Changes since the backup will be lost.
3. Check later deletions and any records you still need to keep before
   reopening. If no compatible release can run the store, keep it offline
   and repair the current installation.

If you have other machines, take them back first and the machine with Studio
last, otherwise their servers show no live values and their menus send nobody
to a game until they are back as well.

For a problem limited to one world, see
[Go back after a world upgrade](../architecture/store-versions.md#go-back-after-a-world-upgrade).

## If something does not work

| You see | Do this |
| --- | --- |
| Atoll refuses to open the store | Check the version and the reported cause. Use a compatible release. |
| The start stopped in the middle | Start the new version again. If you moved the Atoll executable during a bundled server launch, restarting that server can use one of its normal retries. |
| A server does not start | Read the reason in Studio under **Servers**. The [release notes](release-notes.md) name the usual ones. |

## Backup and upgrade reference

- <a id="back-up"></a><a id="set-up-backups-in-a-terminal"></a>[Set up backups](backups.md)
- <a id="restore"></a>[Restore a backup](restore.md)
- [Restart a server](restart.md)
- <a id="what-a-generation-holds"></a>[What a backup holds](../architecture/backups.md#what-a-generation-holds)
- <a id="how-current-a-world-in-a-backup-is"></a>[How current a world in a backup is](../architecture/backups.md#how-current-a-world-in-a-backup-is)
- <a id="when-the-disk-is-blocked"></a>[When the disk is blocked](../architecture/backups.md#when-the-disk-is-blocked)
- <a id="store-versions-and-migrations"></a><a id="before-an-irreversible-upgrade"></a><a id="go-back-after-a-world-upgrade"></a>[Store versions and upgrades](../architecture/store-versions.md)
- <a id="before-the-upgrade-discord-links-are-dropped"></a>[Players link Discord again](release-notes.md#players-link-discord-again)

## Next

- [Release notes](release-notes.md) lists changes to access and integrations.
- [Troubleshooting](troubleshooting.md) helps with startup errors.
