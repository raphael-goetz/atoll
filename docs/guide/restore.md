# Restore a backup

You'll check a backup, restore it into a new folder and sign in before
players return. The original data stays separate.

**You need** an **Owner** sign-in, the complete backup folder, its recovery
key and a version of Atoll that can replay later deletions. Use the same
version or a newer compatible one. The examples call the key `atoll-recovery.key`.
If it's in a password manager, save its one line in a private file.

If Studio is available, **Settings** → **This installation** → **Kept backups**
→ **How to restore** gives you commands for a specific backup. On a new
systemd server, first complete [installation steps 1 to 5](installation.md#install-as-a-systemd-service).

## Before you start

A restore signs everyone out, but old passwords and tokens you withdrew
or replaced after the backup can work again.

1. Close outside access to the game and resource pack ports, including
   any custom ports.
2. Block all outside access to Studio and the API. Close tunnels and stop
   any web server that forwards requests to them. Disconnect remote nodes
   that use this API.
3. Stop every program and pause every scheduled task that uses an Atoll
   token, even on this computer.
4. Stop Atoll. Press Ctrl-C and wait for it to exit, or run
   `sudo systemctl stop atoll.service`.
5. Copy the entire backup folder to a safe place, including the latest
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

Keep outside access closed while you check the restored network.

1. Sign in as an **Owner** on the computer running Atoll. Use the password
   from the backup. Open Studio at the local address Atoll printed, or
   [sign in at the terminal](terminal.md#sign-in-and-run-an-operation)
   on that computer.
2. If anyone else might know an old password, [change your own](invite-helpers.md#change-your-own-password)
   or [give the affected helper a new one](invite-helpers.md#give-somebody-a-new-password).
3. In **Settings** → **Team**, [disable sign-ins again](invite-helpers.md#when-somebody-leaves)
   for anyone who lost access after the backup. Check their roles too.
4. Have each remaining token issuer check their own list locally under
   **Settings** → **Team** → **Tokens for programs**. Under **Manage token**,
   choose **Revoke token** for access that should have ended. For a token
   replaced since the backup, choose **Replace token** and update the
   program with the new value. Keep it stopped for now.
5. Compare `erasures_staged` in the restore report with your records of
   player deletions. Atoll applies the recorded deletions before sign-in.
   If your copy missed any, [complete those requests](privacy-requests.md#erase-a-players-data)
   before reopening access.
6. Review [records kept for a reason](../architecture/backups.md#backups-after-a-restore)
   within 24 hours of the first start.
7. Reopen Studio for your team. Reconnect only the programs, schedules
   and nodes you checked. [A remote node](../architecture/backups.md#servers-after-a-restore)
   may refuse an older copy of the network.
8. Open **Servers**. The lobby starts first. Check the other servers and
   visit your saved worlds while the game ports are still closed to others.
9. **Backups are paused.** In **Settings** → **This installation**, choose
   **Reconnect backups** and use a new, empty folder. Check **Last backup**
   for a new copy.
10. Reopen the game and resource pack ports for players.

For a terminal review, use `account.list` to inspect sign-ins and roles,
`account.password.change` for your password, `account.password.reset` for
helpers and `account.disable` to remove access. Each token issuer can
[list, revoke and replace their tokens](../architecture/backups.md#credentials-after-a-restore).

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
