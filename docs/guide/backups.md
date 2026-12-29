# Set up backups

At the end, Atoll saves your whole network by itself, encrypted, to another
disk. You need

- the owner account,
- a folder on another disk, a network share or a USB disk that stays connected,
- a safe place for one small file, the recovery key.

Atoll keeps running while it makes a backup, and players can stay.

## In Studio

1. Sign in as the owner. On **Home**, choose **Set up backups**. You also find
   it under **Settings**, **This installation**.
2. Studio suggests a folder. If another disk has room, it is there. If Studio
   says that the folder is on the same disk as Atoll, choose a better one: enter
   the full path of a folder on the host, for example `/mnt/backups/atoll`.
   Atoll makes the folder if it is missing. The top folder of a disk is rarely
   empty, so name a new one on it. If Atoll runs as a service, [give it access
   to the folder](installation.md#allow-a-backup-repository) first. Choose
   **Next**.
3. Choose **Save the recovery key**. Look for the file in your downloads, such
   as `atoll-recovery-3fa2c1d0.key`, and move it to a USB stick or another
   computer. To put the key in a password manager, choose **Copy instead**.
4. Tick **I can find it again**, or choose the file under **Check a key file**,
   which proves that it is the right one. Choose **Next**.
5. Keep the suggested times or change them. Choose **Review settings**, then
   **Start backups**.
6. Wait for the first backup. **Settings**, **This installation** then shows
   **Last backup** and when it was.

**Only the recovery key opens your backups. Atoll cannot make it again, and
nobody can help you without it.** Keep a second copy.

**The right key is the one with the mark that Studio shows.** The mark is the
eight characters in the name of the file. You also see it beside the folder
under **Settings**, **This installation**. **Recovery key**, **Check a key
file** there says whether a file opens your backups. The file never leaves your
browser. Delete files with another mark, unless they belong to older backups.

To go on with a folder that holds backups already, enter it and choose its key
file. For a new folder with a key that you have, open **More options** and
choose **I already have a key**. A new key always needs a new, empty folder.
Studio forgets the key when you go on or close the dialog.

**Copy instead** works only over HTTPS or in a browser on the host itself.

## Without a browser

1. Connect a USB stick or another disk for the key. Create the key.

   ```sh
   atoll backup keygen --out /media/offline/atoll-recovery.key
   ```

   If Atoll runs as a service, add `--data-dir /var/lib/atoll/control`. The
   command prints the `recipient`, the public half of the key. Atoll needs only
   that half.

2. Sign in as the owner and start the backups. Replace the folder and the
   `recipient`. Never enter the content of the key file.

   ```sh
   atoll auth login
   atoll ops call backup.configure --review --input '{
     "repository": "/mnt/backups/atoll",
     "recipient": "atoll-recipient-v1-…",
     "interval_minutes": 15,
     "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": 50000000000}
   }'
   ```

   Read what will happen and type `apply`.

3. Take the key away from the host.
4. Check the first backup. `last_success` shows its ID, and `problems` is empty.

   ```sh
   atoll ops call backup.status
   atoll ops call backup.verify
   ```

## Check that you can restore

A backup that nobody has tried is a hope. Once now, and then every few months,
check one with the key as in
[Restore a backup](restore.md#check-the-backup). This changes nothing.

## What you can lose

Atoll saves your accounts, content and settings with every backup. It saves a
world that players change every 15 minutes, and the next backup takes that copy.
With the suggested times you lose about half an hour of building at most, if no
backup failed.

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
