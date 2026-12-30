# Backups

This page says how backups work and what they hold. To set them up, see
[Set up backups](../guide/backups.md). To use one, see
[Restore a backup](../guide/restore.md).

Atoll takes encrypted backups while it runs. Writers are not stopped: the
store is copied from one consistent snapshot, and blob collection waits until
the backup is complete. On the all-in-one host, a backup and the part of a
rollout that prepares or replaces a world wait for each other. This keeps the
saved template and world format together. Players on other servers can keep
playing.

## Operations

| Operation | Grant | Built-in roles | Effect |
| --- | --- | --- | --- |
| `backup.status`, `backup.list`, `backup.verify` | `backups.read` | admin, owner | Inspect settings, generations and object integrity |
| `backup.create` | `backups.run` | admin, owner | Queue a backup for the next scheduler pass |
| `backup.configure` | `backups.manage` and staff approval for the changes below | owner | Repository, recipient, interval and retention |
| `backup.prune` | `backups.manage` and `ops.production` | owner | Queue deletion of the generations its plan lists |

These grants cover the whole installation. A scoped role or credential
cannot inspect or change backups. A disabled schedule refuses manual
creation. Retention and expiry still run unless the installation is suspended.
A successful request queues work. Check `pending`, `last_success` and
`unsatisfied` in `backup.status` for the outcome.

### Change the settings

A staff member with `ops.production` must confirm the initial destination, a
change of destination or recipient, a lower retention count or storage limit, a
deletion, or reattachment after restore. For automation, use `--plan` with
`ATOLL_SERVER` and `ATOLL_TOKEN`. Have a staff member review that exact ID and
digest with `atoll ops call plan.approve --review`. Use the original token with
`--apply <plan_id>`. A token cannot confirm its own plan.

Setup starts after the settings commit. If interrupted, the scheduler retries
it. Every settings change invalidates earlier plans and cancels queued backup
and prune requests. The scheduler checks the repository ID and recipient before
writing or deleting. A missing or replaced disk needs attention. Remount the
original disk or configure a new path. To switch off a missing repository, keep
its recipient and retention unchanged and set `"enabled": false`.

The repository is an empty or missing directory without symbolic links, or an
Atoll repository for the same recipient. It lies outside the data directory. If
a repository was written before this version, start a new one and preserve the
old one for recovery. When moving, keep the old recovery key and account for any
outstanding privacy deadlines on the old disk. A cleanup of the new repository
cannot discharge them.

### Conditions in `unsatisfied`

| State | What to do |
| --- | --- |
| Backups are not configured or are disabled | Configure or enable them |
| The latest run or the setup failed, or no backup has completed yet | Read the message. Atoll tries again at the next interval |
| The last completed backup is missing from the readable catalogue | Check the mount, verify the remaining copy and take a new backup |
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

### Check a generation

`backup.verify` checks every object of a generation by digest without any key.
`atoll restore --verify-only` also needs the recovery key. It decrypts the files
and checks each current world against its checkpoint. It does not check a
separate rollout copy against the digest in the rollout plan.

Without a generation ID, both check the newest generation. They report damage
even if an older generation passes and name that fallback when one is found. If
a manifest cannot be read, the newest generation cannot be established. Verify
the chosen ID explicitly. The offline list from `atoll restore --list` cannot
verify the encrypted file list.

## What a generation holds

| Included | Left out |
| --- | --- |
| A consistent store snapshot with revisions, audit history and outbox | `atoll.redb` itself, completed erasure selectors |
| Every published blob, including asset textures and map previews, verified against its digest | `blobs/private-exports/` (privacy exports must expire) |
| Registered assets and staged map revisions | Temporary file uploads, their parts and resume handles. Start unfinished transfers again after restore |
| Results already in the store and pending result files | Delivered or queued console and arena commands, live menu state and click spools |
| Key files and node identity, encrypted like everything else | The node's artifact cache and the proxy's sanctions cache (rebuilt on demand) |
| The current checkpoint of each persistent world | Live, unsaved world files and temporary terrain in a numbered instance attempt |
| The separate checkpoint kept for an irreversible rollout on the local node | Worlds on remote nodes |
| Every saved revision of each build project | `build/`: open build worlds since their [last save](../guide/building.md#when-your-work-is-saved), and the files of sessions whose last save failed |
| Other node state | Refused game reports and world erasure journals |
| Other files of the data directory | Lock and staging files, detached node volumes under `privacy-nodes/` |

Backups continue while a world writer is finishing an erasure. Those
generations carry the original deletion deadline. Restore finishes the
pending cleanup before sign-in. To get a clean replacement before the
deadline, check the [privacy job](../guide/privacy-requests.md#choose-how-long-atoll-keeps-records)
and drain the affected server. Keep each detached node's original volume
mounted until the job finishes.

## How current a world in a backup is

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

To estimate how much play you could lose, add the checkpoint and backup
intervals and the time both take to finish. Failed runs can make the gap
longer. Check the age of the latest successful generation.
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

## When the disk is blocked

Other programs can block a disk for many seconds. Each game server has a
small monitor process that answers its reports and records its state. These
answers do not wait for the disk. These limits apply:

| Wait | Limit |
| --- | --- |
| A server in play waits for a late answer of its monitor | 30 seconds. Then it saves and ends. It ends sooner if the monitor process is gone |
| A server that is draining, saving or was told to stop waits for an answer | 2 seconds |
| The server itself waits for the disk and does not report | The time in which the monitor sees the disk blocked does not count towards the five-second probe window, up to 30 seconds in all until the server answers again. New players can still be sent there until the limit of the node below is over |
| The node trusts the last state that the monitor wrote to disk | 30 seconds. After that the server gets no new players until a newer state arrives |
| Log lines of a server wait in memory | 1 MiB for each output stream. Later lines are left out, and the log says how many |

If the monitor itself stands still for a second or more, for example on an
overloaded host, that time counts neither towards the probe window nor
towards the shutdown deadline. A blocked disk does not extend the shutdown
deadline: a server that cannot save in time is ended. A stop request, a
console command and a content update are files, so they arrive when the disk
works again.

If a monitor process is killed while one of its disk operations hangs in the
kernel, the system removes the process only when that operation ends. The
server notices the loss only then, or after the 30 seconds.

A running server keeps the monitor it was started with. After an upgrade
these limits apply from its next restart.

## Encryption and integrity

Each generation has a random data key. It seals the generation's file list
with ChaCha20-Poly1305 and is itself sealed to your recipient key with X25519
in the construction of the age file format. The server needs only the public
recipient. Protect the running host separately because it holds live data and keys.
File contents are split into chunks of at most 4 MiB; each chunk is sealed
under its own key, listed in the sealed file list, and stored once under the
BLAKE3 digest of its ciphertext. Unchanged chunks are shared between
generations. `backup.verify` checks every object of a generation by digest
without any key and names each missing, truncated or damaged object.

## Retention and storage limits

The scheduler keeps one generation in each of the latest `hourly` hours,
`daily` days and `weekly` weeks, plus the latest generation. Publication
order decides which copy is newest. Clock time determines only the period.
Older manifests without a sequence sort first, by time and then ID.
Retention runs after successful backups and on its own hourly schedule.
It checks the replacement’s objects before deleting manifests. Missing or
damaged objects cannot displace the last sound copy. Unreadable generations
block object collection until they are repaired.

The `backup.prune` plan counts retained readable manifests and their objects
in `bytes_kept`. Shared objects count once. Unreadable generations can keep
more space in use. Check `last_prune.bytes_held` in `backup.status` after
the run for the measured total.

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

## Copies of a repository

Mirror a consistent repository while the writer is stopped. Include the
marker, objects, manifests and erasure list together. Remove expired
generations from the mirror too. Restore with the complete repository and its
**latest** `erasures.json`, even when you choose an older generation. A list
from before an erasure can still pass authentication. An offline restore cannot
detect that rollback.

If a copy must keep a generation longer than the original, save the latest
list that covers it before the original prunes it. Keep the copy isolated
and record later erasures separately. A newer list that no longer covers
that generation blocks normal recovery. Reconcile all later decisions
before allowing access and expire the separate copy by its deadline.

## How a restore works

The target is a new or empty directory without symbolic links. Restore without
`--generation` looks for the newest copy with intact objects. Check `unreadable`
for skipped manifests. Restore holds a shared repository lease and builds a
private sibling directory. It verifies the files, rebuilds the worlds and syncs
the result before the final rename. A failed build leaves the original target
untouched. A failure syncing the parent after the rename can leave a complete
installation in place. Inspect it before retrying. A later restore to the same
target reclaims abandoned private data under an exclusive lease.

### Erasures after a restore

Use `--verify-only` to check the generation and see the number of applicable
decisions in `erasures_to_replay`. The proxy rebuilds its sanctions cache
from the restored authority.

The restore report gives the number of decisions staged in `erasures_staged`.
Before anyone can sign in and before any restored server starts, Atoll
applies them to the restored records and local node files. The repository
can be offline during this step. If an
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

### Backups after a restore

**Backup writing, retention and expiry are suspended after restore.**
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

### Credentials after a restore

The first start after a restore signs everybody out of Studio. Passwords are
those of the backup: one that was changed or replaced since then works again
as it was. If somebody else may know such an old password, choose a new one
before you open the network, and disable sign-ins that were disabled since
the backup. A password from an invitation ends on its original day.

A backup from before a credential rotation restores the old bearer. It
works again if the delegation is still valid. A later revocation can also
be undone.

Before reconnecting clients, have each issuer check `token.list` against
changes since the backup. Revoke credentials that should no longer work.
For each affected active delegation, plan and confirm `token.rotate` on
the same ID and update its consumer. If the response is lost, plan a new
rotation of that ID. Verify the replacement before reopening access.

### Servers after a restore

The backup runs while the network does, so the files of the local node can be
newer than the records of the control plane. On the first start the node's
records of its servers follow the control plane: every ended generation goes,
with its logs, except those that the control plane lists as started. The copy
in the backup stays. Worlds and other files in the `data` folder of a server
can be newer too. Erasure replay also checks these files. A node on another
host is not part of the backup. It keeps what it saw last and refuses a control plane that
went back behind that.

A restored network starts without running servers. `atoll up` brings back
the lobby. Once the local node has checked that the old processes are gone,
it reports its current capacity and asks to restart servers that were
running at the time of the backup. Lost servers that were serving players
restart one at a time. The lobby takes priority over other local
preparations. Each restart keeps the same host, port and data. The usual
capacity checks, rollout rules and restart limits apply.

Never open the restored directory with a version that predates erasure
replay. It can allow sign-in before the staged decisions run and resume
writing to the original backup repository.

## Run a recovery drill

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
and rejoins. It checks accounts, audit history and blobs, and compares two
Kraken releases, the schemas and the mutation history with the source. It
then checks a block, the whole chest, the player's inventory and a placed piece of
furniture. It prints the seconds from the last recovered change to the
crash and from starting recovery to playing again. The drill uses short
checkpoint intervals and checks consistency without a time threshold.
