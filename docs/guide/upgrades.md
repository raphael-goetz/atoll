# Update Atoll

At the end, your network runs on a new version, with the same worlds, content
and players. You need

- [backups](backups.md) that work, and the recovery key,
- half an hour in which nobody plays. Updating disconnects everybody.

Read the [release notes](release-notes.md) first. They say what you have to do
for the version.

<a id="upgrade"></a>

## Steps

1. Download and check the new archive as in the
   [installation](installation.md), and unpack it into a new folder. Keep the
   old archive.
2. Make a fresh backup. In Studio, open **Settings**, **This installation** and
   choose **Back up now**, then **Request backup**. Wait until **Last backup**
   shows the current time.
3. Copy the folder with the backups to another place. Atoll deletes old backups,
   and you may need this one later.
4. [Check the copy](restore.md#check-the-backup) with the recovery key and the
   new `atoll`.
5. Let running rounds end. A round that is still running when Atoll stops may
   have no result.
6. Stop Atoll.

   - On your own computer, press Ctrl-C and wait until it has ended.
   - On a server, run `sudo systemctl stop atoll.service`.

7. Start the new version.

   - On your own computer, run `./atoll up` in the new folder. Use the same
     options as before. Do not create an account.
   - On a server, do steps 2 and 5 of the [installation](installation.md) in the
     new folder. Do not copy the settings again. Then run
     `sudo systemctl start atoll.service`.

8. Wait for `Atoll is ready`. `atoll --version` shows the version.
9. Join the network and look at a world, a game and Studio.

Studio updates itself with Atoll. Load the page again in every open browser.

If you added other machines, update this host first, then the machines. See
[Before an irreversible upgrade](../architecture/store-versions.md#before-an-irreversible-upgrade).

## Go back

**First look whether the old version can still open your data.** The
[release notes](release-notes.md) say so for every version. If it cannot, the
way back is the backup from step 2. You lose everything that changed since then.

1. Stop Atoll.
2. If the old version cannot open the data, [restore the backup](restore.md)
   into a new folder.
3. Start the old version with that folder.

Some versions also change the backup folder, and then no older version may open
it. The version of today is one of them: you cannot go back, so repair the new
version instead.
[Store versions](../architecture/store-versions.md) has the reasons and the
rules.

A server with a world that went wrong during the update of its program can go
back alone. See
[Go back after a world upgrade](../architecture/store-versions.md#go-back-after-a-world-upgrade).

## If something does not work

| You see | Do this |
| --- | --- |
| Atoll refuses to open the store | You started an older version. Start the new one, or restore the backup. |
| The start stopped in the middle | Start the new version again. It continues where it stopped. |
| A server does not start | Read the reason in Studio under **Servers**. The [release notes](release-notes.md) name the usual ones. |

## Other pages

Older links lead to this page. These parts have their own page now:

- <a id="back-up"></a><a id="set-up-backups-in-a-terminal"></a>[Set up backups](backups.md)
- <a id="restore"></a>[Restore a backup](restore.md)
- [Restart without losing players](restart.md)
- <a id="what-a-generation-holds"></a>[What a backup holds](../architecture/backups.md#what-a-generation-holds)
- <a id="how-current-a-world-in-a-backup-is"></a>[How current a world in a backup is](../architecture/backups.md#how-current-a-world-in-a-backup-is)
- <a id="when-the-disk-is-blocked"></a>[When the disk is blocked](../architecture/backups.md#when-the-disk-is-blocked)
- <a id="store-versions-and-migrations"></a><a id="before-an-irreversible-upgrade"></a><a id="go-back-after-a-world-upgrade"></a>[Store versions and upgrades](../architecture/store-versions.md)
- <a id="before-the-upgrade-discord-links-are-dropped"></a>[Players link Discord again](release-notes.md#players-link-discord-again)
