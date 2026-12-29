# Restore a backup

At the end, your network runs again from a backup. You need

- the folder with the backups, or a copy of it,
- the recovery key, such as `atoll-recovery-3fa2c1d0.key`. The commands below
  call it `atoll-recovery.key`,
- the same version of Atoll or a newer one.

If your key is in a password manager, paste its one line into a file with that
name.

Atoll restores into a new folder. Your old data stays where it is until you
move it. On a new server, first do steps 1 to 5 of the
[installation](installation.md).

If Studio still runs, it writes the commands for you: open **Settings**, **This
installation**, **Kept backups**, then **How to restore**.

## Before you start

1. Copy the folder with the backups to a safe place. Copy all of it.
2. Keep players out until you have checked the result. On a server, close port
   25565 in the firewall.
3. Stop Atoll: press Ctrl-C and wait until it has ended, or run
   `sudo systemctl stop atoll.service`.

## Check the backup

1. List the backups. Replace the folder with yours.

   ```sh
   atoll restore --list --repository /mnt/backups/atoll
   ```

2. Choose one and check it with the key. Replace `<id>`.

   ```sh
   atoll restore --repository /mnt/backups/atoll --generation '<id>' \
     --recovery-key /media/offline/atoll-recovery.key --verify-only
   ```

Go on only if the command ends without an error and `worlds` lists the worlds
you expect. If the check fails, try the next older backup.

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

3. Put the new folder in the place of the old one. On a new server, skip the
   first command.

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
5. If you deleted data of a player after the backup, Atoll deletes it again
   before anybody can sign in. You need to do nothing.
6. If you keep data of a player longer than usual for a reason, check that
   [within 24 hours](../architecture/backups.md#backups-after-a-restore).
7. **Backups are paused.** Open **Settings**, **This installation** and choose
   **Reconnect backups**. Choose a new, empty folder.
8. Let players in again.

## If something does not work

| You see | Do this |
| --- | --- |
| The list of erasures cannot be verified | Use the complete backup folder, not a part of it. Then read [Erasures after a restore](../architecture/backups.md#erasures-after-a-restore). |
| A server is `failed` | Open the server in Studio and read the reason. If it tried too often, repair the cause, open **Settings**, **Developer console** and run `group.reconcile` for it. |
| `Local node repeatedly exited` | See [Troubleshooting](troubleshooting.md#a-restored-installation-does-not-start). |

Never open the restored folder with an older version of Atoll.
[How a restore works](../architecture/backups.md#how-a-restore-works) explains
the rest.
