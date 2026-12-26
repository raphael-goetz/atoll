# Upgrades and backups

An all-in-one host keeps all of its state in one data directory:
`~/.atoll/control` by default and `/var/lib/atoll/control` for the
[systemd unit](installation.md#install-as-a-systemd-service). It holds the
store, the audit log, keys, the node root and the lobby. Keep it private.

For the [quickstart](quickstart.md), run the commands from the unpacked
folder and use `./atoll` wherever the guide says `atoll`. Under systemd use
the installed executable. Run client commands on the host as your own user.

## Back up

Atoll takes encrypted backups while it runs. Writers are not stopped: the
store is copied from one consistent snapshot, and blob collection waits until
the backup is complete.

On the all-in-one host, a backup and the part of a rollout that prepares
or replaces a world wait for each other. This keeps the saved template and
world format together. Players on other servers can keep playing.

1. Choose a private, writable folder on removable media. Substitute its path
   for `/media/offline` throughout this guide. Create the recovery key once.

   ```sh
   atoll backup keygen --out /media/offline/atoll-recovery.key
   ```

   The command prints a public `recipient` key. The key file is the only way
   to read your backups. Store it offline, away from the data directory and
   away from the backup repository, and keep a second copy in a safe place.
   **If you lose the recovery key, every backup is unrecoverable.** Atoll
   cannot recreate it and support cannot help. It refuses to overwrite an
   existing key file or to write one inside the data directory.

2. With Atoll running, sign in as the owner. Skip the login if already
   signed in. Replace the sample `recipient` below with the public value
   printed in step 1. Never paste the contents of the key file.

   The example uses the folder systemd creates. For the quickstart, run
   `echo "$HOME/.atoll/backups"` and paste the resulting absolute path into
   `repository` instead. Atoll creates the repository when you apply the
   plan. Keep it outside the data directory, preferably on a separate disk.
   To use another folder with systemd, [allow writes to
   it](installation.md#allow-a-backup-repository) first.

   ```sh
   atoll auth login --server http://127.0.0.1:8080
   atoll ops call backup.configure --review --input '{
     "repository": "/var/lib/atoll/backups",
     "recipient": "atoll-recipient-v1-…",
     "interval_minutes": 15,
     "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": 50000000000}
   }'
   ```

   Read the plan and type `apply` to confirm. The first backup starts within
   seconds. The plan describes retention even if you leave `retention` out and
   get the default. If it lists generations under `removed`, applying it
   deletes them and needs the production approval (`ops.production`), as
   `backup.prune` does.

   A plan for the path that is already configured is refused while that
   directory holds no repository. Check that its disk or network share is
   mounted. If its disk has died, you can still switch backups off: send the
   same `retention` and `recipient` with `"enabled": false`. That plan shows
   the advice as a warning and creates nothing. A new path gets a new
   repository. Atoll no longer looks after the
   old one, and the plan names it: delete its generations by hand, before the
   deadline of any open privacy erasure.

3. Run `atoll ops call backup.status` until `last_success` shows the new
   generation. Run `atoll ops call backup.verify` and check that `generation`
   matches its ID and `problems` is empty. For a test with the recovery key
   use [offline verification](#restore). The `unsatisfied` list in
   `backup.status` names every unmet policy.

   | State | What to do |
   | --- | --- |
   | Backups are not configured or are disabled | Configure or enable them |
   | The latest run failed, or no backup has completed yet | Read the message. Atoll tries again at the next interval |
   | The newest backup is older than twice the interval | Look for a failed run or a stopped host |
   | Retained generations exceed the storage limit | Keep fewer generations or raise `max_bytes` |
   | Backup manifests cannot be read | Repair the named files in `generations/` or remove them. Until then those generations cannot be restored, are not deleted even after a privacy erasure, and no space is freed |
   | The repository holds no generation that can be read | Nothing can be restored. Run `backup.create` |
   | Every generation that can be read is from before a privacy erasure | They are deleted within days. Make sure that a new backup succeeds |

| Operation | Grant | Built-in roles | Effect |
| --- | --- | --- | --- |
| `backup.status`, `backup.list`, `backup.verify` | `backups.read` | admin, owner | Inspect settings, generations and object integrity |
| `backup.create` | `backups.run` | admin, owner | Take a generation now |
| `backup.configure` | `backups.manage`, and `ops.production` if its plan deletes generations | owner | Repository, recipient, interval and retention |
| `backup.prune` | `backups.manage` and `ops.production` | owner | Delete the generations its plan lists |

Taking and checking backups is routine administration. Where backups go and
which generations are deleted is an owner decision.

### What a generation holds

| Included | Left out |
| --- | --- |
| Every store record with its revision, the audit history and the outbox | `atoll.redb` itself (replaced by the snapshot) |
| Every published blob, verified against its digest | `blobs/private-exports/` (privacy exports must expire) |
| Key files and node identity, encrypted like everything else | The node's artifact cache (rebuilt on demand) |
| The current checkpoint of each persistent world | A persistent world's live, unsaved files |
| The separate checkpoint kept for an irreversible rollout on the local node | Worlds on remote nodes |
| Every saved revision of each build project | `build/`: open build worlds since their [last save](building.md#when-your-work-is-saved), and the files of sessions whose last save failed |
| All other files of the data directory | Lock and staging files |

### How current a world in a backup is

A backup holds each persistent world as of its last checkpoint, not its live
files. A running server takes one every 15 minutes. Set the interval in its
configuration; `0` leaves only the final checkpoint of a shutdown:

```toml
[server.storage]
checkpoint_seconds = 900
```

A new world gets its first checkpoint after a minute at the latest. A
checkpoint needs free space for a full copy of the world and a tenth more, and
the two newest ones are kept. If one fails, the previous one stays current and
the server logs a warning.

A checkpoint makes the game wait twice, each time within one tick. The log
line shows both, in `flush_ms` and `stalled_ms`:

| Wait | Limit |
| --- | --- |
| The server writes unsaved changes to disk (`flush_ms`, and again at the start of `stalled_ms`) | None. The engine cannot stop halfway through a save |
| It copies what changed in the last seconds (`settling_ms`, part of `stalled_ms`) | About half a second and 256 MiB. Past either, the checkpoint is given up and the previous one stays current. From the third in a row that is logged as a warning |

The checkpoint at shutdown has neither limit. If the flush takes long, set a
shorter `checkpoint_seconds`, so that less is unsaved each time. Entities of
all loaded chunks are written every time, so a smaller `view_distance` or
a faster disk helps as well.

To estimate how much play you could lose, add the checkpoint and backup
intervals and the time both take to finish. Failed runs can make the gap
longer. Check the age of the latest successful generation.

### Encryption and integrity

Each generation has a random data key. It seals the generation's file list
with ChaCha20-Poly1305 and is itself sealed to your recipient key with X25519
in the construction of the age file format. Only the public recipient reaches
the server, so a stolen server and repository together still reveal nothing.
File contents are split into chunks of at most 4 MiB; each chunk is sealed
under its own key, listed in the sealed file list, and stored once under the
BLAKE3 digest of its ciphertext. Unchanged chunks are shared between
generations. `backup.verify` checks every object of a generation by digest
without any key and names each missing, truncated or damaged object.

### Retention and storage limits

The scheduler keeps the newest generation of each of the latest `hourly`
hours, `daily` days and `weekly` weeks, plus the newest generation, and
deletes the rest without asking again. It does so after every backup, every
hour, and within seconds of a new configuration, also while backups are
disabled or fail. Manifests are deleted first; an object is deleted only when
no surviving generation lists it.

A backup that fails removes only the objects it wrote itself. What happens
when there is no room depends on what ran out:

| No room | What Atoll does |
| --- | --- |
| The backup would exceed `max_bytes` | It measures the whole backup. If the generations that this backup replaces under the retention free enough, it deletes them and tries once more. Otherwise it deletes nothing and the run fails |
| The disk of the repository is full | It deletes the same generations and tries once more. The missing size is unknown, so the second attempt can fail as well, and those generations are gone |
| The disk of the data directory is full | It deletes nothing and the run fails |

The newest generation is never deleted to make room.

A privacy erasure records a backup deadline. Every generation taken before
the erasure is deleted one day before that deadline, even if retention would
keep it. If that would leave no readable generation and backups are enabled,
Atoll takes a new backup first. While that fails, the last ones stay until
about two hours before the deadline. Then they are deleted, and nothing can be
restored until a backup succeeds.

## Restore

Stop Atoll and its game servers. Keep the old data until you have checked
the restored installation. **Isolate the first start from players and remote
nodes.** Before reopening access, [replay earlier erasures](../architecture/privacy.md)
from your current records and check the restored worlds.

Use a new or empty target and the recovery key for this repository. For a downgrade, use the previous executable and add
`--generation <id>` to select the verified pre-upgrade backup. Otherwise
the examples restore the newest readable generation.

For the quickstart, press Ctrl-C and wait for Atoll to exit. If you chose
another repository, substitute its path below. The first command checks
the backup without writing any files. Continue only on success.

```sh
./atoll restore --repository "$HOME/.atoll/backups" \
  --recovery-key /media/offline/atoll-recovery.key --verify-only
./atoll restore --repository "$HOME/.atoll/backups" \
  --recovery-key /media/offline/atoll-recovery.key \
  --target "$HOME/.atoll/control-restored"
```

Check the reported generation and world count. Disconnect the key. Start with
`./atoll up --data-dir "$HOME/.atoll/control-restored"`. Use the same
`--data-dir` on later starts and with `./atoll status`.

For the all-in-one systemd unit, restore as the service account. On a fresh
host, [install the unit](installation.md#install-as-a-systemd-service)
first and return the repository to its configured path, owned by `atoll`.
The key belongs to the user who created it. Give the service account a
private copy in `/run` only for this command. Remove it even if restore
fails.

```sh
sudo systemctl stop atoll.service
sudo install -m 0600 -o atoll -g atoll /media/offline/atoll-recovery.key /run/atoll-restore.key
sudo -u atoll /usr/local/bin/atoll restore --repository /var/lib/atoll/backups \
  --recovery-key /run/atoll-restore.key \
  --target /var/lib/atoll/control-restored
sudo rm /run/atoll-restore.key
```

After a successful restore, check the generation and world count and
disconnect the key. If `control` exists, move it aside with the first
command below, choosing an unused name. Skip that command on a fresh host
without `control`. Stop if any move fails. The unit always opens `control`.

```sh
sudo mv -T /var/lib/atoll/control /var/lib/atoll/control-before-restore
sudo mv -T /var/lib/atoll/control-restored /var/lib/atoll/control
sudo systemctl enable --now atoll.service
```

Wait for the ready message in `journalctl -u atoll.service -f`. Then check
`sudo -u atoll /usr/local/bin/atoll status --data-dir /var/lib/atoll/control`.

Without `--generation`, the newest generation that can be read is restored.
The report names manifests that cannot be read under `unreadable`; one of them
may be newer. `--generation <id>` picks another generation (see
`backup.list`), and one with an unreadable manifest is refused by name.
`--verify-only` decrypts and checks a generation without writing anything.
Restore refuses a non-empty target, a target in use by another restore,
a missing or wrong recovery key, and any
object or file whose digest does not match; it names each problem and leaves
the target empty again. The one exception is `node/dev/cursor.json`: restore
leaves this file out without checking it, while `--verify-only` still names a
damaged one. Every persistent world is rebuilt from its
checkpoint.

The backup runs while the network does, so the files of the local node can be
newer than the records of the control plane. On the first start the node's
records of its servers follow the control plane: every ended generation goes,
with its logs, except those that the control plane lists as started. The copy
in the backup stays. Worlds and other files in the `data` folder of a server
stay as the backup read them and can be newer. A node on another host is not
part of the backup. It keeps what it saw last and refuses a control plane that
went back behind that.

A restored network starts without running servers. `atoll up` brings back
the lobby. Once the local node has checked that the old processes are gone,
it reports its current capacity and asks to restart servers that were
running at the time of the backup. Lost servers that were serving players
restart one at a time. The lobby takes priority over other local
preparations. Each restart keeps the same host, port and data. The usual
capacity checks, rollout rules and restart limits apply.

Sign in again and check `instance.list`. Use the network ID from
`atoll status --json` on the restored data directory. For a group with a
`failed` server, check the reason first.
If the server ran out of retries, correct the cause and review a new plan
with its group ID. For a persistent world, confirm that the replacement
will use the host and data you restored before typing `apply`.

```sh
atoll auth login --server http://127.0.0.1:8080
atoll ops call instance.list --input '{"network_id":"<network>"}'
atoll ops call group.reconcile --review \
  --input '{"network_id":"<network>","group_id":"<group>"}'
```

If an earlier version starts the restored folder first, it leaves the file
`node/dev/restored` in place. The first start of a newer version then removes
the old generations as described above, and starts no server until those that
still run have ended.

Earlier versions could end the start of a restored installation with
`Local node repeatedly exited` and "inconsistent assignment, identity or
resource reservation". See
[Troubleshooting](troubleshooting.md#a-restored-installation-does-not-start).

### Run a recovery drill

The provisional targets are 15 minutes of lost writes and 30 minutes to
recover. Check both on hardware like yours. The store goes back to the
snapshot in the selected backup. A world goes back further, to its
[last checkpoint](#how-current-a-world-in-a-backup-is) in that generation.
Allow for both intervals, the time the backup takes and any failed runs.

From a source checkout, run the automated drill with

```sh
cargo test -p atoll --test up restore_drill_recovers_a_playable_survival_world -- --nocapture
```

A bot changes a survival world before and after a scheduled backup. The
test kills the network, removes its data, restores into an empty folder
and rejoins. It checks accounts, audit history and blobs, then checks a
block, the whole chest, the player's inventory and a placed piece of
furniture. It prints the seconds from the last recovered change to the
crash and from starting recovery to playing again. The drill uses short
checkpoint intervals and checks consistency without a time threshold.

## Upgrade

### Before the upgrade: Discord links are dropped

Links between a Minecraft player and a Discord account that an earlier version
stored never proved who owns the Discord account. The first start of this
version deletes them and their open codes. Players link again with
`/link discord` after you [set up Discord](discord.md). The previous version
refuses a store that this version has started with, so going back means
restoring the backup taken before the update.

The operations `discord.link.request`, `discord.link.confirm` and
`discord.link.remove` and the grant `discord.link` no longer exist. The role
`integration.discord` holds no Discord grant any more; remove it from accounts
and revoke tokens that were issued only for it. A custom role that names
`discord.link` keeps its other grants and can be assigned and removed as before.
Webhooks to Discord keep working and need no change.

If you build your own host program with an external verifier that uses the
provider name `discord`, its links stay as they are, but it can no longer add new
ones: only the signed command does. Remove such links with `player.unlink` if you
do not trust them.

### After the upgrade: roles reach support conversations

[Live support](support.md) stores private conversations with players. Existing
role holders get access without a new assignment:

- `supporter` can read and answer them, and read and write staff notes.
- `moderator` and `admin` can read, assign and escalate them. They cannot
  answer or read notes unless they also hold `supporter`.
- The owner can do all of it.
- A custom role or token that already holds `support.read` or `support.respond`
  gets what these grants allow now. Tokens see states, but no message text, and
  cannot answer.

Check who holds these roles and grants before you tell players about `/support`.

The proxy now answers `/support` itself, before a server sees it. If one of your
servers has its own `/support` command, players no longer reach it. Rename it.

### Before the upgrade: webhook addresses are no longer shown

`webhook.get` and `webhook.list` return only scheme and host of an address, for
example `https://receiver.example.invalid/…`. Change scripts that read the full
address, and keep the addresses somewhere else. They are sealed with a second
key file, `webhook-urls.key`, next to `webhooks.key` in the data directory.
Atoll's backups hold both; if you copy files by hand, copy both. See
[the address is a secret](../architecture/webhooks.md#the-address-is-a-secret).

### Before an irreversible upgrade

Pause writable group rollouts, including automatic deployments from Kraken.
Upgrade the control plane first, then the node agents. Wait for a fresh
`node.health` sample with `world_recovery: true` from every owner before
resuming writable rollouts. An older agent can supervise other servers but
cannot start a writer that needs a checkpoint instruction.

**A remote world needs its own backup.** The installation backup covers
only the local node. Stop admissions and drain the remote writers before
taking the installation backup. Save each remote node's data and ownership
records at the same recovery point, including its cursor and each world's
checkpoint. Keep the writers stopped until the copies are complete. Test
recovering the installation and those nodes together in isolation before
upgrading. A node refuses a controller behind its cursor. Never delete the
cursor to force a remote node to accept an older assignment.

### Steps

1. Download, verify and unpack the new archive in a separate folder as in
   the [quickstart](quickstart.md). Keep the old archive and executables.
2. With the old version running, [set up backups](#back-up) if needed.
   Record the current `last_success.id` from `atoll ops call backup.status`.
   Run `atoll ops call backup.create --review`, read the plan and type
   `apply`. Wait for a new ID in `backup.status`. Save that ID and check it
   with `atoll ops call backup.verify --input '{"generation":"<id>"}'`.
   Make a separate copy of the repository so retention cannot remove this
   generation during the upgrade. The online check verifies stored objects.
   For this upgrade and any irreversible change, **check the copy with the recovery key**
   on an isolated host. Use the new archive's executable and replace the
   path and ID with the separate copy and the ID you saved.

   ```sh
   ./atoll restore --repository /mnt/offline/atoll-backups \
     --generation '<id>' --recovery-key /media/offline/atoll-recovery.key \
     --verify-only
   ```

   Continue only on success with the exact `generation`, an empty
   `problems` list and the expected number of persistent local `worlds`.
   The keyed check decrypts files and checks each current world against
   its checkpoint. It does not check a separate rollout copy against
   the digest in the rollout plan. Disconnect the recovery key.
3. Stop Atoll with Ctrl-C or `sudo systemctl stop atoll`. It drains the lobby
   first. Persistent worlds write their final checkpoint; a rollout refuses to
   upgrade a persistent world whose old writer did not report a verified
   checkpoint.
4. For the quickstart, change to the new unpacked folder and run
   `./atoll up` with the same data directory and options as before. Skip
   account creation. Under systemd, copy the new `atoll`,
   `atoll-proxy` and `systemd/*.service` files as in the
   [installation guide](installation.md#install-as-a-systemd-service), keep
   `/etc/atoll` and run `sudo systemctl daemon-reload` followed by
   `sudo systemctl start atoll.service`.
5. Check `atoll status` with the same data directory. `atoll --version`
   prints the version, source revision and build target.

### After the upgrade: save a local model provider again

A model provider at a loopback or private address, so every local provider,
now needs a permission that only an owner of the whole installation has. One
saved by an earlier version is not contacted until an owner opens **Tern
settings** in each network concerned, checks the address and saves it again.
Until then Tern says so and AI moderation assist is off; it resumes by itself
after the save. A provider at a public address keeps working.

### After the upgrade: add the second menu schema

This concerns networks that installed the menu and NPC schemas with an earlier
version. In Studio, choose **Install built-in types** in the content
explorer of Kraken CMS, or run `kraken.schema.install_interactions`. It
adds version 2 of `atoll.menu` and version 3 of `atoll.npc` next to the
earlier versions, and the new schema `atoll.hologram`. Entries of earlier
versions stay valid, menus of version 1 keep working, and Tern can draft menus
again.

New menus use version 2. A menu of version 1 cannot name an operation, move a
player to another group or give a kit with the built-in roles. To bring one to
version 2, call `kraken.draft.patch` in a draft with `"version": 2`, with your
edits or with `"edits": []`, then submit and publish the draft. The fields stay
the same.

Bringing a menu to version 2 or an NPC to version 3 has two consequences,
because a release that is brought back must keep every entry's schema version:

- `kraken.release.restore` refuses a whole earlier release that holds the
  entry in an earlier version ("restore would change the deployed schema version").
  Restore the other entries by naming their IDs in `entries`, or correct the
  entry in a draft and publish that. If one of the two releases carries its own
  build, only the draft is left.
- `kraken.rollout.schedule` refuses the release that moves the entry, because
  it could not go back by itself. Publish that release directly, and use
  guarded rollouts again for the ones after it.

### After the upgrade: add NPCs with a place and holograms

A network of `atoll up` gets version 3 of `atoll.npc` and the new schema
`atoll.hologram` at the next start. In another network, install the built-in
types again, as above. NPCs of earlier versions stay
valid and are not shown, because they have no place. To show one, bring it to
version 3 with `kraken.draft.patch` and add `placements`. The two consequences
above hold for this step as well. In version 3 a skin must be 64 by 64 pixels.

An operation approved with `menu.actions.approve` can now be started from a
menu slot, an NPC, a reply in its dialogue and a hologram. This includes the
approvals given before the upgrade. Look through them with
`menu.actions.list` and take back with `menu.actions.revoke` what players
should not start there.

### Store versions and migrations

| Check | What happens |
| --- | --- |
| Store format | The store records its on-disk format. A binary refuses to open a store written in a newer format and changes nothing. |
| Table schemas | Each table records its schema version. A table upgrade runs in one transaction; a table newer than the binary is refused. |
| Store migrations | Each batch commits with its progress. Start the new version again to finish an interrupted migration. Until it finishes, the old version refuses to start. |

Each migration declares how to go back. Stop the new version first.

| Declaration | Going back to the previous version |
| --- | --- |
| `rollback` | After the migration finishes, start the previous executable on the same data directory. The data stays in place. Upgrading again skips the completed migration. |
| `requires_restore` | Use the previous executable to [restore](#restore) into an empty directory with `--generation <id>` from step 2. Start that version on the restored directory. Changes since the backup are lost. |

The final batch of a `rollback` migration records the exact ordered list of
migrations the previous reader must know. Only that reader can open the
store with one extra completed migration. If you skipped several migrations,
the declaration is missing, the old executable predates this check or the
format or table checks fail, use the backup. You can also restore if the
new version cannot finish the upgrade.

This version records two store migrations. Even if Discord links were
already removed, the previous controller refuses the new recovery records.
To downgrade, restore the verified generation from step 2.

| Migration | Declaration | Effect |
| --- | --- | --- |
| `discord.drop-unverified-links` | `requires_restore` | Deletes the [unverified Discord links](#before-the-upgrade-discord-links-are-dropped). |
| `control.world-recovery-v1` | `requires_restore` | Protects restored writer states and the history of incompatible server revisions from older controllers. |

### Go back after a world upgrade

For a compatible change the old template can use the current world. For
an irreversible change (`restore_required`), a failed rollout or a request
to go back halts the rollout and stops the upgraded writers.
The way back through this checkpoint ends when the next rollout of this group starts, including an automatic content rollout.
Read `rollout.recovery` in `group.get`. Follow the
[world recovery steps](../../crates/atoll-control/README.md#recover-a-halted-world-rollout).
Requesting the stop and applying the restore each require `ops.production`
approval, even in development. The node restores each affected world's
verified pre-upgrade checkpoint and starts the old template. If the original
writer failed during its final save, the plan asks to use its last verified
local checkpoint instead. **Later changes to those worlds are lost.**

If a checkpoint or its host is lost, or the next rollout has already begun,
recover from the backups taken [before the upgrade](#before-an-irreversible-upgrade).
For a remote world, recover the matching node and controller together,
with all other writers fenced. Restoring the installation alone can discard
unrelated changes and cannot recover that remote world.

### Changes for scripts

These versions add `atoll auth login`, which keeps a session for later
commands. Scripts on a machine or account where somebody signed in see this:

| Command | Before | Now |
| --- | --- | --- |
| `atoll system info`, `atoll ops list`, `atoll ops describe` after a sign-in | Answered from this machine with exit code 0 | Ask the host of the sign-in. Exit code 3 if the session has ended, 6 if the host does not answer. The message names the host. |
| The same commands if `~/.atoll/sessions.json` is damaged or other users can read it | Did not read a file | Exit code 7 until you sign in again or remove the file. If the file is damaged, or other users can change it or its directory, `atoll auth login` needs `--server` or `ATOLL_SERVER` |
| `atoll system info` with `ATOLL_SERVER` set | Answered from this machine | Asks that server |
| `atoll ops call plan.list` | Did not exist | Returns an object with `plans` and `more` |
| A plan without `--json` | Printed the plan | Prints one more line on standard output with the next step. `--json` output is unchanged. |
| `atoll ops list` against a host, without `--json` and without `--scope` | Printed the operations | Prints one more line on standard output if operations are missing because they need a network |

A second `atoll auth login` to the same host ends the session it replaces. Its
confirmations no longer count, and commands that still run with it fail, for
example a long `atoll ops upload`. Scripts that run in parallel each use their
own `HOME` or `ATOLL_SESSION`. [Review from a
script](../architecture/ai.md#review-from-a-script) says how long the session
of a reviewer must last.

A script that must not depend on a sign-in sets `HOME` to its own directory or
names `--server` and its own `ATOLL_TOKEN`. `atoll auth logout` restores the
local answers.
