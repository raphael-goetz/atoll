# Upgrades and backups

An all-in-one host keeps all of its state in one data directory:
`~/.atoll/control` by default and `/var/lib/atoll/control` for the
[systemd unit](installation.md#install-as-a-systemd-service). It holds the
store, the audit log, keys, the node root and the lobby. Keep it private.

## Back up

Atoll takes encrypted backups while it runs. Writers are not stopped: the
store is copied from one consistent snapshot, and blob collection waits until
the backup is complete.

1. Create the recovery key once, on the machine or on removable media,
   outside the data directory:

   ```sh
   atoll backup keygen --out /media/offline/atoll-recovery.key
   ```

   The command prints a public `recipient` key. The key file is the only way
   to read your backups. Store it offline, away from the data directory and
   away from the backup repository, and keep a second copy in a safe place.
   **If you lose the recovery key, every backup is unrecoverable.** Atoll
   cannot recreate it and support cannot help. It refuses to overwrite an
   existing key file or to write one inside the data directory.

2. Configure the repository as the owner. The repository must be outside the
   data directory, preferably on another disk. Under the systemd units,
   [allow writing to it](installation.md#allow-a-backup-repository) first.
   The operations below work
   through REST, MCP and the CLI alike; the CLI form needs `ATOLL_SERVER` and
   `ATOLL_TOKEN` for the running host:

   ```sh
   atoll ops call backup.configure --plan --input '{
     "repository": "/srv/atoll-backups",
     "recipient": "atoll-recipient-v1-…",
     "interval_minutes": 15,
     "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": 50000000000}
   }'
   ```

   Read the plan, then apply it. The first backup starts within seconds. The
   plan shows the retention in words, also when you leave `retention` out and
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

3. Watch `atoll ops call backup.status`. Its `unsatisfied` list names every
   unmet policy:

   | State | What to do |
   | --- | --- |
   | Backups are not configured or are disabled | Configure or enable them |
   | The latest run failed, or no backup has completed yet | Read the message. Atoll tries again at the next interval |
   | The newest backup is older than twice the interval | Look for a failed run or a stopped host |
   | Retained generations exceed the storage limit | Keep fewer generations or raise `max_bytes` |
   | Backup manifests cannot be read | Repair the named files in `generations/` or remove them. Until then those generations cannot be restored, are not deleted even after a privacy erasure, and no space is freed |
   | The repository holds no generation that can be read | Nothing can be restored. Run `backup.create` |
   | Privacy erasure deadline not confirmed | Reconnect the original repository, repair unreadable manifests and check the next cleanup. A replacement disk cannot confirm deletion on the old one |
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
| A consistent store snapshot with revisions, audit history and outbox | `atoll.redb` itself, completed erasure selectors and the temporary file cleanup queue |
| Every published blob, verified against its digest | `blobs/private-exports/` (privacy exports must expire) |
| Key files and node identity, encrypted like everything else | The node's artifact cache and the proxy's sanctions cache (rebuilt on demand) |
| The current checkpoint of each persistent world | A persistent world's live, unsaved files |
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

While checkpoints and backups succeed, a world in the newest backup is at most
as old as both intervals together.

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

An approved privacy erasure needs the configured repository even when
backups are disabled. Keep it mounted and writable. Atoll records the
generations present at erasure and schedules their deletion one day before
the deadline, even if retention would keep them. If that would leave no
readable generation and backups are enabled, Atoll takes a new backup first.
While that fails, the last ones stay until about two hours before the deadline.
Then they are deleted, and nothing can be restored until a backup succeeds.

If the local node holds player files, restart Atoll with that node and its
servers stopped to finish cleanup. Until then the erased player cannot sign
back in to that network. If the node volume is missing, reconnect it before
restarting. New backups filter the files while the node is still running.

## Restore

Stop Atoll and its local node and servers. Use the complete repository with
its **latest** `erasures.json`, even when you choose an older generation.
Keep this file current on every recovery copy. A valid old copy of the list
can pass authentication and omit newer deletions. An offline restore cannot
detect that rollback. A repository you replaced no longer receives new
decisions. Reconcile those decisions and expire its generations by hand.

Restore into an empty or new directory, then start the same or a newer
version of Atoll that supports erasure replay.

```sh
atoll restore --repository /srv/atoll-backups \
  --recovery-key /media/offline/atoll-recovery.key \
  --target /var/lib/atoll/control-restored
atoll up --data-dir /var/lib/atoll/control-restored
```

Without `--generation`, the newest generation that can be read is restored.
The report names manifests that cannot be read under `unreadable`; one of them
may be newer. `--generation <id>` picks another generation (see
`backup.list`), and one with an unreadable manifest is refused by name.
`--verify-only` decrypts and checks a generation without writing anything.
Its `erasures_to_replay` count shows how many decisions apply. Restore
refuses a non-empty target, a missing or wrong recovery key, and any
object or file whose digest does not match. It names each problem and leaves
the target empty again. Restore skips the node cursor and any old
`proxy/sanctions/` cache. The proxy rebuilds that cache from the restored
control store. Use `--verify-only` to check skipped files too. Each persistent
world is rebuilt from its checkpoint.

The restore report gives the number of decisions staged in `erasures_staged`.
Before anyone can sign in, Atoll applies them to the restored records and
local node files. The repository can be offline during this step. If an
owner cannot finish, startup stops and reports the owner and progress.
Repair the problem and restart with the **same target**. Committed decisions
stay complete. If the restore command itself was interrupted, restore again
into a new empty directory. Keep the old target private. Never remove the
incomplete-restore marker to force startup.

**If the list cannot be verified**, restore and verification stop. This
includes generations made before erasure replay was available. Find the
latest intact repository first. If `erasures.pending` is present and the
original host survives, let its backup scheduler reconcile the interruption
before retrying. Do not remove the file by hand.

Only if you accept that erased data may return, add
`--allow-missing-erasures`. The report includes `erasure_warning` when Atoll
uses this override. It still stages decisions it can verify from the last
published list. Keep the installation isolated until you have reconciled
missing decisions and checked retained evidence. An override restore cannot
update or prune its source repository. Restore again with a verified list
or configure a new repository and handle the old deadlines manually.

Check `backup.status` after recovery. The restored settings still name the
original repository path. If it moved, point `backup.configure` at its new
location. Check `privacy.retention.preview` for exceptions and compare them
with any reviews made after the erasure.

The backup runs while the network does, so the files of the local node can be
newer than the records of the control plane. On the first start the node's
records of its servers follow the control plane: every ended generation goes,
with its logs, except those that the control plane lists as started. The copy
in the backup stays. Worlds and other files in the `data` folder of a server
can be newer too. Erasure replay also checks these files. A node on another
host is not part of the backup. It keeps what it saw last and refuses a control plane that
went back behind that.

A restored network starts without running servers. `atoll up` starts the lobby
again. Other servers that ran at the time of the backup usually become
`failed`, and nothing replaces them by itself. The same holds for a server
that had used up its restarts. Look for them with `instance.list`, and run
`group.reconcile` once for each group that has one:

```sh
atoll ops call instance.list --input '{"network_id":"<network>"}'
atoll ops call group.reconcile --plan \
  --input '{"network_id":"<network>","group_id":"<group>"}'
```

Apply each plan.

Never open the restored directory with a version that predates erasure
replay. It can allow sign-in before the staged decisions run.

Earlier versions could end the start of a restored installation with
`Local node repeatedly exited` and "inconsistent assignment, identity or
resource reservation". See
[Troubleshooting](troubleshooting.md#a-restored-installation-does-not-start).

Writes after the newest generation are lost, so the interval bounds the
recovery point of the store: 15 minutes meets the provisional limit. A world
goes back to its [last checkpoint](#how-current-a-world-in-a-backup-is) in
that generation. The automated
restore drill (`restore_drill_rebuilds_a_destroyed_installation_within_the_limits`
in `crates/atoll/tests/up.rs`) backs up a running installation, deletes it,
restores it and starts it. It compares accounts, audit history, blobs and
world checkpoints. It also checks two Kraken releases, schemas and mutation
history against the verified source archive, then reports elapsed time
against the provisional 30 minute recovery time.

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

### Steps

1. Download and verify the new archive as in the [quickstart](quickstart.md).
2. Run `atoll ops call backup.create --plan`, apply it, and wait until
   `backup.status` shows the new generation. `backup.verify` must report no
   problems.
3. Stop Atoll with Ctrl-C or `sudo systemctl stop atoll`. It drains the lobby
   first. Persistent worlds write their final checkpoint; a rollout refuses to
   upgrade a persistent world whose old writer did not report a verified
   checkpoint.
4. Replace the executable. Under systemd, copy the new `atoll`,
   `atoll-proxy` and `systemd/*.service` files as in the
   [installation guide](installation.md#install-as-a-systemd-service), keep
   `/etc/atoll` and run `systemctl daemon-reload`.
5. Start Atoll. `atoll --version` prints the version, source revision and
   build target.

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
| Store migrations | Larger upgrades run in batches. Each batch commits with its progress, so an interrupted upgrade resumes where it stopped when Atoll starts again. A store that records a migration this binary does not know is refused. |

Every store migration declares how to go back:

| Declaration | Going back to the previous version |
| --- | --- |
| `rollback` | The old version could read the changed data, but it refuses a store that records a migration it does not know. Until that is fixed, go back as for `requires_restore`. |
| `requires_restore` | Restore the backup taken in step 2 with the old version, then start it. |

This version contains one store migration:

| Migration | Declaration | Effect |
| --- | --- | --- |
| `discord.drop-unverified-links` | `requires_restore` | Deletes the [unverified Discord links](#before-the-upgrade-discord-links-are-dropped). |

Persistent worlds follow the same rule: a rollout that changes a world
irreversibly needs the checkpoint recorded before the upgrade to go back.

To roll back, stop Atoll, restore the generation taken in step 2 into a new
directory and start the previous executable with that directory.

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
