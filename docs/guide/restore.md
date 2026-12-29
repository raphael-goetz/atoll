# Restore a backup

You'll check a backup, restore it into a new folder and sign in before
players return. The original data stays separate.

**You need** the complete backup folder, its recovery key and a compatible
version of Atoll that can replay later deletions. Use the same version
or a newer compatible one. The commands call the key `atoll-recovery.key`.
If it's in a password manager, save its one line in a private file.

If Studio is available, **Settings** → **This installation** → **Kept backups**
→ **How to restore** gives you commands for a specific backup. On a new
systemd server, first complete [installation steps 1 to 5](installation.md#install-as-a-systemd-service).

## Before you start

1. Keep players out until you've checked the result. Close public access to
   the game and resource pack ports, including any custom ports.
2. Stop Atoll. Press Ctrl-C and wait for it to exit, or run
   `sudo systemctl stop atoll.service`.
3. Copy the entire backup folder to a safe place, including the latest
   `erasures.json`. This file records which player data must stay deleted.

> **Careful.** An old copy can pass its checks even if it lacks recent
> deletions. Compare [separate copies](../architecture/backups.md#copies-of-a-repository)
> with your records before anyone gets access.

## Check the backup

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`. For example, `atoll up` becomes
`cargo run --locked -p atoll -- up`. Keep any options that follow.

1. List the backups. Replace the folder with yours.

   ```sh
   atoll restore --list --repository /mnt/backups/atoll
   ```

2. Choose one and check it with the key. Replace `<id>`.

   ```sh
   atoll restore --repository /mnt/backups/atoll --generation '<id>' \
     --recovery-key /media/offline/atoll-recovery.key --verify-only
   ```

**It worked if the check finishes without errors and `generation` matches
the ID you chose.** `worlds` counts saved worlds. `erasures_to_replay` counts
later deletions to apply. If a copy is damaged, try an older one. If the
key or deletion list fails verification, find the right files first.

For a check only, stop here. To restore, choose one of the methods below.
Use a new or empty destination without symbolic links.

## Restore on your own computer

1. Restore into a new folder.

   ```sh
   atoll restore --repository /mnt/backups/atoll --generation '<id>' \
     --recovery-key /media/offline/atoll-recovery.key \
     --target "$HOME/.atoll/control-restored"
   ```

2. Take the key away from the computer.
3. Start Atoll with the new folder. Use this folder from now on.

   ```sh
   atoll up --data-dir "$HOME/.atoll/control-restored"
   ```

## Restore on a server with systemd

The service account `atoll` must be able to read the key and own the result.

1. If the backup folder comes from another computer, give it to the service
   account. Then give the account a copy of the key.

   ```sh
   sudo chown -R atoll:atoll /mnt/backups/atoll
   sudo install -m 0600 -o atoll -g atoll /media/offline/atoll-recovery.key /run/atoll-restore.key
   ```

2. Restore into a new folder. Delete the copy of the key, also if the restore
   fails.

   ```sh
   sudo -u atoll /usr/local/bin/atoll restore --repository /mnt/backups/atoll \
     --generation '<id>' --recovery-key /run/atoll-restore.key \
     --target /var/lib/atoll/control-restored
   sudo rm /run/atoll-restore.key
   ```

3. Continue only after a successful restore. Check that `control-before-restore`
   doesn't exist. Put the new folder in place of the old one. On a new server
   without a `control` folder, skip the first command.

   ```sh
   sudo mv -T /var/lib/atoll/control /var/lib/atoll/control-before-restore
   sudo mv -T /var/lib/atoll/control-restored /var/lib/atoll/control
   ```

4. Start Atoll and wait for `Atoll is ready`.

   ```sh
   sudo systemctl enable --now atoll.service
   journalctl -u atoll.service -f
   ```

## After the restore

1. Sign in to Studio. Everybody was signed out, and the passwords are those of
   the backup. If somebody else may know an old password, [choose a new
   one](invite-helpers.md#change-your-own-password) first, and disable again the
   sign-ins that you disabled after the backup.
2. Open **Servers**. The lobby starts
   first, then the other servers that ran at the time of the backup.
3. Join and look at your worlds.
4. Look at the access tokens of your programs. A token that you withdrew or
   replaced after the backup is valid in its old form again.
   [Replace it](../architecture/backups.md#credentials-after-a-restore).
5. Check the restore report's `erasures_staged` against your records. Atoll
   applies these deletions before sign-in. Account for any later decisions
   missing from an offline copy before allowing access.
6. If you keep data of a player longer than usual for a reason, check that
   [within 24 hours](../architecture/backups.md#backups-after-a-restore).
7. **Backups are paused.** Open **Settings**, **This installation** and choose
   **Reconnect backups**. Choose a new, empty folder.
8. Check **Last backup** for the new destination.
9. Restore player access only after checking worlds, credentials and deletions.

**It worked if the lobby and your saved worlds open, old access is removed
and backups are running again.**

## If something does not work

If restoration stopped halfway, inspect the target before retrying. It can
already contain a complete restore. If startup stopped while applying
deletions, fix the reported cause and restart with the same target.

| You see | Do this |
| --- | --- |
| The list of erasures cannot be verified | Use the complete backup folder, not a part of it. Then read [Erasures after a restore](../architecture/backups.md#erasures-after-a-restore). |
| A server is `failed` | Open the server in Studio and read the reason. If it tried too often, repair the cause, open **Settings**, **Developer console** and run `group.reconcile` for it. |
| `Local node repeatedly exited` | See [Troubleshooting](troubleshooting.md#a-restored-installation-does-not-start). |

Never open the restored folder with an older version of Atoll.
[How a restore works](../architecture/backups.md#how-a-restore-works) explains
the rest.

## Next

- [Set up backups](backups.md) keeps new saves separate from the restore source.
- [Answer a privacy request](privacy-requests.md) explains how to check retained player data.
