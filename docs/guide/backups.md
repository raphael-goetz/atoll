# Set up backups

Atoll will save encrypted copies of your network on a schedule while players
stay online. You'll check that the first copy can be opened with your key.

**You need** an **Owner** account, a folder on another disk or network
share that stays connected, and a separate safe place for the recovery key.

> **Careful.** Atoll is pre-alpha. Test a restore before relying on backups.
> If you lose the recovery key, Atoll can't replace it or open the backups.

## In Studio

1. On **Home**, choose **Set up backups**. You can also start in
   **Settings** → **This installation**.
2. Check the suggested folder. If it's on the same disk as Atoll, enter a full
   path on another disk, such as `/mnt/backups/atoll`. For a systemd service,
   [give it access](installation.md#allow-a-backup-repository) first.
3. Choose **Next**. Use an empty folder for a new key. Atoll can create it.
4. Choose **Save the recovery key**. Look for a file like
   `atoll-recovery-3fa2c1d0.key` in your downloads. For a password manager,
   choose **Copy instead** if your browser allows it.
5. Keep two copies of the key away from both the server and its backup disk.
6. Use **Check a key file** to test your saved copy, or tick
   **I can find it again** once you've found it.
7. Choose **Next**.
8. Check the schedule. Studio suggests backups every 15 minutes, keeping
   24 hourly, 7 daily and 4 weekly copies with no size limit.
9. Choose **Review settings**.
10. Check the folder and choose **Start backups**.

**It worked if Last backup under Settings → This installation shows a recent
time.** Now [check a copy with your key](#check-that-you-can-restore).

## Find the right key

The eight characters in the filename match the mark next to the backup
folder. Under **Recovery key**, use **Check a key file** to verify a file in
your browser. The key stays on your computer. Keep older keys for any
older backups that still need them.

To continue with an existing folder, use **Choose the key file** for that
folder. To use an existing key with a new folder, open **More options** →
**I already have a key**. Studio forgets a new key when you continue or
close the dialog.

## Without a browser

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. Choose a folder on another disk. If Atoll runs as a systemd service,
   [give the service write access](installation.md#allow-a-backup-repository)
   first. Use the same path for the mount, `ReadWritePaths` and the
   backup settings below. This example uses `/srv/atoll-backups`.
2. Connect a separate disk or USB stick for the recovery key. Choose
   a new file on it. For systemd, add `--data-dir /var/lib/atoll/control`
   to this command.

   ```sh
   atoll backup keygen --out /media/offline/atoll-recovery.key
   ```

   Existing files are never replaced. If Atoll reports that the directory
   could not be synced, keep the file. Before setting up backups, retry with
   a new filename on reliable storage and use the new recipient.

3. Copy the `recipient` printed in the terminal. This is the public half
   of the key. Put the key file somewhere safe, away from the server.
4. Sign in as the owner.

   ```sh
   atoll auth login
   ```

5. Replace the folder and `recipient` below. Never paste the contents
   of the key file. The example limits storage to 50 billion bytes.

   ```sh
   atoll ops call backup.configure --review --input '{
     "repository": "/srv/atoll-backups",
     "recipient": "atoll-recipient-v1-…",
     "interval_minutes": 15,
     "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": 50000000000}
   }'
   ```

6. Read the plan and type `apply` to save the settings.
7. Check that the first backup finished. The settings can be saved
   even if the first copy fails.

   ```sh
   atoll ops call backup.status
   ```

   Read `last_failure` and `unsatisfied` even after a successful run.
   A copy can disappear later. Fix any reported problem and check again.
   Continue when `last_success` shows an `id` and a recent `created_at`,
   and `generations` is at least 1.

8. Replace `<id>` with that backup's ID to check its stored files.

   ```sh
   atoll ops call backup.verify --input '{"generation":"<id>"}'
   ```

**It worked if `generation` matches the ID and `problems` and `unreadable`
are both empty lists (`[]`).** This checks the stored files without
decrypting them. Now check the same backup with your recovery key.

## Check that you can restore

[Check a backup with your recovery key](restore.md#check-the-backup) now
and every few months. The `--verify-only` command decrypts and checks the
backup without restoring files.

## What you can lose

The backup includes accounts, content, settings and the latest complete
save of each persistent world. By default a running world tries to make a
save every 15 minutes. A separate backup schedule picks up that save.
Both take time. A delay, full disk or failed save can leave a much older
world in the backup.

Unsaved work in an open build project is missing. Check
[when your work is saved](building.md#when-your-work-is-saved) first.

A backup covers this host only. A machine that you added to the network needs
[its own
backup](../architecture/store-versions.md#before-an-irreversible-upgrade).

[What a generation holds](../architecture/backups.md#what-a-generation-holds)
has the full list. One saved state is called a generation there.

## If something does not work

| Atoll says | Do this |
| --- | --- |
| The last backup failed | Read the message under it. Atoll tries again at the next time. |
| The newest backup is too old | Look for a failed backup. Check that the host was running. |
| The storage limit is reached | Keep fewer backups or allow more space, both under **Change settings**. |
| The folder is unavailable or has changed | Connect the same disk again. |
| Backups are paused after a restore | Choose **Reconnect backups** and a new, empty folder. |

[Conditions](../architecture/backups.md#conditions-in-unsatisfied) lists every
message. Later changes keep the same key. For a new key, use a new, empty
folder.

## Next

- [Restore a backup](restore.md) checks a saved copy and starts it in a new folder.
- [Update Atoll](upgrades.md) protects the old data before you switch versions.
