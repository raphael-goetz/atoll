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
   atoll backup keygen --data-dir /var/lib/atoll/control --out /media/offline/atoll-recovery.key
   ```

   The command prints a public `recipient` key. The key file is the only way
   to read your backups. Store it offline, away from the data directory and
   away from the backup repository, and keep a second copy in a safe place.
   **If you lose the recovery key, every backup is unrecoverable.** Atoll
   cannot recreate it and support cannot help. It refuses to overwrite an
   existing key file. The location check covers only the selected data
   directory. Use your installation’s real path for `--data-dir`, or omit
   it for the default installation.

2. Use the installation scope as an owner. Choose an absolute path outside
   the data directory, preferably on another disk. Use a missing or empty
   directory without symbolic links, or an existing Atoll repository for
   this recipient. Under systemd, [allow writing to it](installation.md#allow-a-backup-repository)
   first. Use a staff session from `atoll auth login`, or specify the server
   and an API token with `ATOLL_SERVER` and `ATOLL_TOKEN`.

   ```sh
   atoll ops call backup.configure --plan --input '{
     "repository": "/srv/atoll-backups",
     "recipient": "atoll-recipient-v1-…",
     "interval_minutes": 15,
     "retention": {"hourly": 24, "daily": 7, "weekly": 4, "max_bytes": 50000000000}
   }'
   ```

   Review the destination, recipient, retention periods and generations
   listed under `removed`. A staff member with `ops.production` must confirm
   the initial destination, a change of destination or recipient, a lower
   retention count or storage limit, a deletion, or reattachment after restore.
   In a staff session, repeat the command with the same input and replace
   `--plan` with `--apply <plan_id> --approve-plan <digest>`. For a token
   plan, have a staff member review that exact ID and digest with
   `atoll ops call plan.approve --review`. Then use the original token to run
   the command with `--apply <plan_id>`. A token cannot confirm its own plan.

   Setup starts after the settings commit. If interrupted, the scheduler
   retries it. Every settings change invalidates earlier plans and cancels
   queued backup and prune requests. The scheduler checks the repository ID
   and recipient before writing or deleting. A missing or replaced disk
   needs attention. Remount the original disk or configure a new path.
   To switch off a missing repository, keep its recipient and retention
   unchanged and set `"enabled": false`.

   If a repository was written before this version, start a new one and
   preserve the old one for recovery. When moving, keep the old recovery
   key and account for any outstanding privacy deadlines on the old disk.
   A cleanup of the new repository cannot discharge them.

3. Watch `atoll ops call backup.status`. Its `unsatisfied` list names every
   unmet policy:

   | State | What to do |
   | --- | --- |
   | Backups are not configured or are disabled | Configure or enable them |
   | The latest run failed, or no backup has completed yet | Read the message. Atoll tries again at the next interval |
   | The newest backup is older than twice the interval | Look for a failed run or a stopped host |
   | Retained generations exceed the storage limit | Keep fewer generations or raise `max_bytes` |
   | Atoll could not check one or more generations | Preserve the manifests. Check the mount, permissions and referenced objects. Verify a separate recovery copy with its key. Cleanup and privacy erasure may be delayed |
   | The repository holds no generation that can be read | Nothing can be restored. Run `backup.create` |
   | A privacy erasure covers every usable generation | Enable backups and make space for a verified replacement before the deadline |
   | The repository is busy | Wait for the current operation to finish and check again. The generation count and size are unknown during inspection failures |
   | The repository is unavailable or changed | Check the mount, repository ID and recipient before retrying |
   | Retention failed | Check the last error and free space. Retention retries independently of backup creation |
   | A previous repository still needs to confirm privacy erasures | Reattach the old repository and let expiry finish. Check offline copies separately |
   | Backups are suspended after restore | Keep the recovery source separate and review `backup.configure` before reattaching |

| Operation | Grant | Built-in roles | Effect |
| --- | --- | --- | --- |
| `backup.status`, `backup.list`, `backup.verify` | `backups.read` | admin, owner | Inspect settings, generations and object integrity |
| `backup.create` | `backups.run` | admin, owner | Queue a backup for the next scheduler pass |
| `backup.configure` | `backups.manage` and staff approval for the changes above | owner | Repository, recipient, interval and retention |
| `backup.prune` | `backups.manage` and `ops.production` | owner | Queue deletion of the generations its plan lists |

These grants cover the whole installation. A scoped role or credential
cannot inspect or change backups. A disabled schedule refuses manual
creation. Retention and expiry still run unless the installation is suspended.
A successful request queues work. Check `pending`, `last_success` and
`unsatisfied` in `backup.status` for the outcome.

### What a generation holds

| Included | Left out |
| --- | --- |
| A consistent store snapshot with revisions, audit history and outbox | `atoll.redb` itself, completed erasure selectors |
| Every published blob, including asset textures and map previews, verified against its digest | `blobs/private-exports/` (privacy exports must expire) |
| Registered assets and staged map revisions | Temporary file uploads, their parts and resume handles. Start unfinished transfers again after restore |
| Results already in the store and pending result files | Delivered or queued console and arena commands, live menu state and click spools |
| Key files and node identity, encrypted like everything else | The node's artifact cache and the proxy's sanctions cache (rebuilt on demand) |
| The current checkpoint of each persistent world | Live, unsaved world files and temporary terrain in a numbered instance attempt |
| Every saved revision of each build project | `build/`: open build worlds since their [last save](building.md#when-your-work-is-saved), and the files of sessions whose last save failed |
| Other node state | Refused game reports and world erasure journals |
| Other files of the data directory | Lock and staging files, detached node volumes under `privacy-nodes/` |

Backups continue while a world writer is finishing an erasure. Those
generations carry the original deletion deadline. Restore finishes the
pending cleanup before sign-in. To get a clean replacement before the
deadline, check the [privacy job](moderation.md#data-retention-and-privacy-requests)
and drain the affected server. Keep each detached node's original volume
mounted until the job finishes.

### How current a world in a backup is

A backup needs a complete checkpoint for every persistent world it finds.
A missing first checkpoint, a broken checkpoint, a missing referenced
template or release blob, a missing required service key or a link in
the source can stop publication. Check the server logs and retry after
the checkpoint completes. The default interval between checkpoint attempts
is 15 minutes. Setting it to `0` leaves only the final shutdown checkpoint.

```toml
[server.storage]
checkpoint_seconds = 900
```

With periodic checkpoints enabled, a world without a checkpoint gets its
first attempt within a minute. A world with a checkpoint waits for the
configured interval. Copying, saving and verification take additional time. A
checkpoint needs free space for a full copy of the world and a tenth more, and
the two newest ones are kept. If an attempt fails, the previous one stays
current. The server logs the first two consecutive settling budget overruns
at info level and warns from the third onward.

A periodic checkpoint pauses the game twice. The log reports both pauses
in `flush_ms` and `stalled_ms`.

| Wait | Limit |
| --- | --- |
| The server writes unsaved changes to disk (`flush_ms`, and again at the start of `stalled_ms`) | None. The engine cannot stop halfway through a save |
| It copies what changed in the last seconds (`settling_ms`, part of `stalled_ms`) | About half a second and 256 MiB. Past either, the checkpoint is given up and the previous one stays current. |

The checkpoint at shutdown has neither limit. If the flush takes long, set a
shorter `checkpoint_seconds`, so that less is unsaved each time. Entities of
all loaded chunks are written every time, so a smaller `view_distance` or
a faster disk helps as well.

After two seconds without tick progress the node marks the server locally
unready. Routing can still use an earlier health observation until it expires.
With both the node and server updated, an announced periodic checkpoint on
a writable server gets up to 60 seconds from the last advancing tick.
When ticks resume, the normal five-second probe window starts again.
Readiness requires a successful connection. Shutdown has a separate deadline.
The settling budget includes the scan and comparisons but cannot interrupt
a filesystem call or engine flush.
Check `backup.status` for the latest snapshot time and the oldest
captured checkpoint publication time when available. That time is taken
from the local checkpoint pointer and can change when files are restored.

### Encryption and integrity

Each generation has a random data key. It seals the generation's file list
with ChaCha20-Poly1305 and is itself sealed to your recipient key with X25519
in the construction of the age file format. The server needs only the public
recipient. Protect the running host separately because it holds live data and keys.
File contents are split into chunks of at most 4 MiB; each chunk is sealed
under its own key, listed in the sealed file list, and stored once under the
BLAKE3 digest of its ciphertext. Unchanged chunks are shared between
generations. `backup.verify` checks every object of a generation by digest
without any key and names each missing, truncated or damaged object.

### Retention and storage limits

The scheduler keeps one generation in each of the latest `hourly` hours,
`daily` days and `weekly` weeks, plus the latest generation. Publication
order decides which copy is newest. Clock time determines only the period.
Older manifests without a sequence sort first, by time and then ID.
Retention runs after successful backups and on its own hourly schedule.
It checks the replacement’s objects before deleting manifests. Missing or
damaged objects cannot displace the last sound copy. Unreadable generations
block object collection until they are repaired.

If `max_bytes` would be exceeded, Atoll measures the complete incoming
generation. It keeps objects that the new generation reuses, and counts only
space that deleting the replaced generations can actually release. Chunks
that do not fit may need temporary space on the installation disk. The
newest usable copy stays. A physical disk failure or unrelated disk use
can still stop publication after space has been reclaimed. If a directory
sync fails after a rename, keep the repository intact and verify it before
retrying. The manifest may already be visible.

One day before a privacy deadline, Atoll tries to expire generations whose
snapshots predate the decision or still have a pending world cleanup for
that decision. It excludes those generations before
choosing the retention slots. If all usable copies would go, even an
approved prune needs a verified replacement. If creation is disabled or
fails, expiry remains outstanding and can miss the deadline. Enable backups,
free space or repair the repository promptly. Keep old and offline copies
under the same privacy policy.

An approved privacy erasure needs the configured repository even when
backups are disabled. Keep it mounted and writable.

## Restore

Stop Atoll and its local node and servers. Preserve the recovery source on separate, preferably read-only
media. List the candidates offline and verify the chosen generation with
the matching recovery key. If verification fails, work backwards through
the listed generations. The offline inventory alone cannot verify the
encrypted file list. Restore into a new or empty directory without links.

Use the complete repository with
its **latest** `erasures.json`, even when you choose an older generation.
Mirror a consistent repository while the writer is stopped. Include the
marker, objects, manifests and erasure list together. Remove expired
generations from the mirror too. A list from before an erasure can still
pass authentication. An offline restore cannot detect that rollback.

If a copy must keep a generation longer than the original, save the latest
list that covers it before the original prunes it. Keep the copy isolated
and record later erasures separately. A newer list that no longer covers
that generation blocks normal recovery. Reconcile all later decisions
before allowing access and expire the separate copy by its deadline.

Restore into an empty or new directory, then start the same or a newer
version of Atoll that supports erasure replay.

```sh
atoll restore --list --repository /srv/atoll-backups
atoll restore --repository /srv/atoll-backups --generation <id> \
  --recovery-key /media/offline/atoll-recovery.key --verify-only
atoll restore --repository /srv/atoll-backups --generation <id> \
  --recovery-key /media/offline/atoll-recovery.key \
  --target /var/lib/atoll/control-restored
```

Without a generation ID, `backup.verify` and `--verify-only` check the newest
generation. They report damage even if an older generation passes and name
that fallback when one is found. If a manifest cannot be read, the newest
generation cannot be established. Verify the chosen ID explicitly.
Restore without `--generation` looks for the newest copy with intact
objects. Check `unreadable` for skipped manifests. Restore holds a shared
repository lease and builds a private sibling directory. It verifies the
files, rebuilds the worlds and syncs the result before the final rename.
A failed build leaves the original target untouched. A failure syncing the
parent after the rename can leave a complete installation in place. Inspect
it before retrying. A later restore to the same target reclaims abandoned
private data under an exclusive lease.

Use `--verify-only` to check the generation and see the number of applicable
decisions in `erasures_to_replay`. The proxy rebuilds its sanctions cache
from the restored authority.

The restore report gives the number of decisions staged in `erasures_staged`.
Before anyone can sign in, Atoll applies them to the restored records and
local node files. The repository can be offline during this step. If an
owner cannot finish, startup stops and reports the owner and progress.
Repair the problem and restart with the **same target**. Committed decisions
stay complete.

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

Keep a drill isolated from production. Start the recovered
installation with `atoll up --data-dir /var/lib/atoll/control-restored`.
**Backup writing, generation pruning and backup expiry are suspended after restore.**
Studio and `backup.status` show this state. Once this installation should
own backups, review and apply a fresh `backup.configure` plan. A separate
destination keeps the original recovery points out of its retention policy.

The first start prints a deadline **24 hours later** for reviewing privacy
holds. Replay applies approved deletions immediately. It does not expire
records by age. Before the deadline, use `privacy.retention.preview` to
compare the restored holds with later releases and renewals. The list
includes expired holds during this review period. Apply any extensions
with `privacy.retention.change`. The first privacy sweep can run at the
deadline. Restarting Atoll does not extend it.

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
replay. It can allow sign-in before the staged decisions run and resume
writing to the original backup repository.

Earlier versions could end the start of a restored installation with
`Local node repeatedly exited` and "inconsistent assignment, identity or
resource reservation". See
[Troubleshooting](troubleshooting.md#a-restored-installation-does-not-start).

Writes after the chosen snapshot are lost. A 15-minute interval is a
scheduling target. Measure the age of the last successful snapshot to
check the recovery point. A world goes back to its [last checkpoint](#how-current-a-world-in-a-backup-is) in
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
   `backup.status` shows the new generation. Check its `last_success.id` with
   `atoll ops call backup.verify --input '{"generation":"<id>"}'`. Proceed
   only if that generation has no problems.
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
| `requires_restore` | Recover into a new directory with a version that supports the repository's erasure list. Follow the rollback limits below. |

This version runs the following store migrations.

| Migration | Declaration | Effect |
| --- | --- | --- |
| `discord.drop-unverified-links` | `requires_restore` | Deletes the [unverified Discord links](#before-the-upgrade-discord-links-are-dropped). |
| `privacy.private-event-audiences` | `requires_restore` | Removes actor identifiers from private events. Replay requires the original live receipt. Case and appeal retries no longer keep a second copy of the conversation. |
| `privacy.erasure-replay` | `requires_restore` | Prevents older hosts from opening a store that needs erasure replay and review. Restore sets this marker before publishing the directory. |

Upgrade game nodes before they submit delayed results. A node now stamps
each round when it ends. After the controller retires its first set of
erasure records, it refuses older reports with no timestamp.

Persistent worlds follow the same rule: a rollout that changes a world
irreversibly needs the checkpoint recorded before the upgrade to go back.

Before a rollback, stop Atoll and follow [Restore](#restore) in isolation.
Use a release that honors backup suspension and understands the repository
and every recorded migration.
Initializing the erasure list upgrades the repository marker to format 2.
An older program cannot replay later deletions. Never give it the repository
or a restored data directory, even for the backup taken before the upgrade.
If no compatible release can run the store, keep it offline and repair the
current installation. Reconcile later deletions and holds before admitting
players or staff.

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
