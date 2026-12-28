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

### Set up backups in Studio

1. Sign in as the owner. On **Home**, choose **Set up backups**. The same
   dialog opens under **Settings → This installation**.
2. Enter the full path of a folder on the host, for example
   `/mnt/backups/atoll`. Use another disk than the one with the data folder.
   Atoll makes the folder if it is missing, but the user that runs Atoll must
   be allowed to write there. Without such a disk, `$HOME/.atoll/backups`
   works for a host that you start yourself. Under systemd, [allow writes to
   it](installation.md#allow-a-backup-repository) first. If Atoll refuses a
   folder, Studio says why. The top folder of a disk is rarely empty, so make
   a new one on it.
3. Choose **Save the recovery key** and move the file from your downloads to
   a USB stick or another computer. Its name holds the mark of the key, for
   example `atoll-recovery-3fa2c1d0.key`. **Copy instead** puts the key on the
   clipboard for a password manager. The clipboard needs HTTPS or Studio on
   the host itself. Tick **I can find it again**, or choose the file under
   **Check a key file**, which proves that it is the right one.
4. Keep the suggested schedule or change it, then choose **Review settings**
   and **Start backups**. Home stops warning after the first backup.

**Only the recovery key opens your backups. Atoll can’t make it again.**
Your browser makes it and sends the host only the public half, the recipient.
Studio forgets the secret half when you go on or close the dialog. If you
don't trust the host that far, run `atoll backup keygen` on another computer
and enter only the recipient under **More options**.

**The key that counts is the one whose mark Studio shows.** The mark is the
first eight characters of the public half. It stands in the name of the file,
in the review and beside the folder under **Settings → This installation**.
There, **Recovery key → Check a key file** also tells whether a file opens
these backups. The file never leaves your browser. Keep two copies of that key
and delete files with another mark, unless they belong to older backups.

If you change the settings later or reconnect after a restore, the same key
stays in use. A new key needs a new, empty folder. To go on with a folder that
holds backups already, enter it and choose its key file. **More options** in
the second step also takes the recipient of a key that you made in a terminal.

To restore, put the key file on the host. If it is in a password manager,
paste its one line into a file. Then follow [Restore](#restore).

### Set up backups in a terminal

Use this on a server without a browser.

1. Choose a private, writable folder on removable media. Substitute its path
   for `/media/offline` throughout this guide. Create the recovery key once.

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

2. With Atoll running, sign in as the owner at installation scope. Skip the login if already
   signed in. Replace the sample `recipient` below with the public value
   printed in step 1. Never paste the contents of the key file.

   The example uses the folder systemd creates. For the quickstart, run
   `echo "$HOME/.atoll/backups"` and paste the resulting absolute path into
   `repository` instead. Use an empty or missing directory without
   symbolic links, or an Atoll repository for the same recipient. Keep it outside the data directory, preferably on a separate disk.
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

   Review the destination, recipient, retention periods and generations
   listed under `removed`. A staff member with `ops.production` must confirm
   the initial destination, a change of destination or recipient, a lower
   retention count or storage limit, a deletion, or reattachment after restore.
   In a staff session, type `apply` after reviewing the plan. For automation,
   use `--plan` with `ATOLL_SERVER` and `ATOLL_TOKEN`. Have a staff member
   review that exact ID and digest with `atoll ops call plan.approve --review`.
   Use the original token with `--apply <plan_id>`. A token cannot confirm
   its own plan.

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

3. Run `atoll ops call backup.status` until `last_success` shows the new
   generation. Run `atoll ops call backup.verify` and check that `generation`
   matches its ID and `problems` is empty. For a test with the recovery key
   use [offline verification](#restore). The `unsatisfied` list in
   `backup.status` names every unmet policy.

   | State | What to do |
   | --- | --- |
   | Backups are not configured or are disabled | Configure or enable them |
   | The latest run or the setup failed, or no backup has completed yet | Read the message. Atoll tries again at the next interval |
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
| The separate checkpoint kept for an irreversible rollout on the local node | Worlds on remote nodes |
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

### When the disk is blocked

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

Stop Atoll, its local node and its game servers. Preserve the old installation and a
separate, preferably read-only copy of the repository. Use a new or empty
target without symbolic links. **Isolate the first start from players and
remote nodes** until you have checked credentials and privacy holds.

List the available generations offline. Replace `<id>` below with the
chosen ID. Use the backup from before the change for a downgrade. Check
the exact generation with its recovery key and confirm the expected number
of local worlds. If verification fails, work backwards through the list.
The offline inventory alone cannot verify the encrypted file list.

For the quickstart, press Ctrl-C and wait for Atoll to exit. If you chose
another repository, substitute its path below. Continue only if each command succeeds.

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
./atoll restore --list --repository "$HOME/.atoll/backups"
./atoll restore --repository "$HOME/.atoll/backups" --generation '<id>' \
  --recovery-key /media/offline/atoll-recovery.key --verify-only
./atoll restore --repository "$HOME/.atoll/backups" --generation '<id>' \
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
sudo -u atoll /usr/local/bin/atoll restore --list --repository /var/lib/atoll/backups
sudo install -m 0600 -o atoll -g atoll /media/offline/atoll-recovery.key /run/atoll-restore.key
sudo -u atoll /usr/local/bin/atoll restore --repository /var/lib/atoll/backups \
  --generation '<id>' --recovery-key /run/atoll-restore.key --verify-only
sudo -u atoll /usr/local/bin/atoll restore --repository /var/lib/atoll/backups \
  --generation '<id>' --recovery-key /run/atoll-restore.key \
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

Never open the restored directory with a version that predates erasure
replay. It can allow sign-in before the staged decisions run and resume
writing to the original backup repository.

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
and rejoins. It checks accounts, audit history and blobs, and compares two
Kraken releases, the schemas and the mutation history with the source. It
then checks a block, the whole chest, the player's inventory and a placed piece of
furniture. It prints the seconds from the last recovered change to the
crash and from starting recovery to playing again. The drill uses short
checkpoint intervals and checks consistency without a time threshold.

## Upgrade

Upgrade the node agents before enabling [map lighting on Arena](../architecture/distros.md#dynamic-lighting)
because older agents reject assignments that require `dynamic_light` as `invalid_manifest`.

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

Bring every server executable to this version before you build a pack with
furniture. An older server refuses packs that this version builds.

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
3. Let running game rounds end and wait until their results appear in
   `atoll ops call game.results.list`. Versions that did not record who started
   a round leave results behind that the new version refuses. The node keeps a
   refused result in the server's `data/refused` folder.
   Then stop Atoll with Ctrl-C or `sudo systemctl stop atoll`. It drains the lobby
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
adds version 2 of `atoll.menu` and version 4 of `atoll.npc` next to the
earlier versions, and the new schema `atoll.hologram`. Entries of earlier
versions stay valid, menus of version 1 keep working, and Tern can draft menus
again.

New menus use version 2. A menu of version 1 cannot name an operation, move a
player to another group or give a kit with the built-in roles. To bring one to
version 2, call `kraken.draft.patch` in a draft with `"version": 2`, with your
edits or with `"edits": []`, then submit and publish the draft. The fields stay
the same.

Bringing a menu to version 2 or an NPC to version 4 has two consequences,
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

A network of `atoll up` gets version 4 of `atoll.npc` and the new schema
`atoll.hologram` at the next start. In another network, install the built-in
types again, as above. NPCs of versions 1 and 2 have no place. To show one,
bring it to version 4 with `kraken.draft.patch` and add `placements`. The two
consequences above hold for this step as well. Version 3 keeps its placements
and skins. A skin must be 64 by 64 pixels. Version 4 adds the option
`"follow_viewer": true` to turn the NPC's head towards nearby players. All
existing NPCs keep their placed facing.

An operation approved with `menu.actions.approve` can now be started from a
menu slot, an NPC, a reply in its dialogue and a hologram. This includes the
approvals given before the upgrade. Look through them with
`menu.actions.list` and take back with `menu.actions.revoke` what players
should not start there.

### After the upgrade: releases and the files of their packs

- Update the control host first, then the nodes. Earlier versions cannot read
  the releases and submissions of this one correctly, so the only way back is
  the backup from before the upgrade.
- A draft that was submitted or approved before the upgrade has to be submitted
  and approved again. Until then approval, publication and guarded rollouts
  refuse it with "This submission is from before the upgrade". Change and save
  the draft in Studio and choose **Request review**, or call
  `kraken.review.request` for it as it is. Start a promotion or a restore again.
- Releases from before this version do not say which files their packs use, also
  when you promote them. A release that changes only texts or other entries
  outside the pack keeps the pack that players have. The first release with a
  change to the resource pack records its files, and its comparison lists every
  file of the pack as new.
- A server whose template names a `required_entry` that is not in its release,
  or with another schema, no longer starts. Correct the template first.

### After the upgrade: bind old service secrets to a network

Before granting a secret, update the template's pinned server executable to a build that
accepts secrets on its startup pipe. The agent advertises `service_secrets`
in its heartbeat. A node without that signal cannot take a revision with
grants. The signal covers the agent only. An older pinned executable can
still reject the startup message.

An installation-wide `secret.list` shows `network_id` as `null` for older
credentials and ones set before the first network existed. No server gets
these entries. [Set the credential again](make-a-game.md#give-a-game-a-service-secret)
in its intended network, then remove the old entry with `secret.delete`
from the installation scope using `"unbound": true` and no `network_id`.
When several networks exist, select one for each change.

The store holds ciphertext. Keep the control host's separate `secrets.key`
with the protected backup. Restoring the store alone leaves values unreadable.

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
| `requires_restore` | Recover into a new directory with a version that supports the repository's erasure list. Follow the rollback limits below. Changes since the backup are lost. |

The final batch of a `rollback` migration records the exact ordered list of
migrations the previous reader must know. Only that reader can open the
store with one extra completed migration. If you skipped several migrations,
the declaration is missing, the old executable predates this check or the
format or table checks fail, use the backup. You can also restore if the
new version cannot finish the upgrade.

This version runs the following store migrations in this order. Even if
Discord links were already removed, the previous version refuses the store
afterwards.

| Migration | Declaration | Effect |
| --- | --- | --- |
| `discord.drop-unverified-links` | `requires_restore` | Deletes the [unverified Discord links](#before-the-upgrade-discord-links-are-dropped). |
| `control.world-recovery-v1` | `requires_restore` | Protects restored writer states and the history of incompatible server revisions from older controllers. |
| `privacy.private-event-audiences` | `requires_restore` | Removes actor identifiers from private events. Replay requires the original live receipt. Case and appeal retries no longer keep a second copy of the conversation. |
| `privacy.erasure-replay` | `requires_restore` | Prevents older hosts from opening a store that needs erasure replay and review. Restore records this marker before publishing the directory, also for a backup from before the upgrade. |
| `moderation.unresolved-cases-v1` | `rollback` | Adds open and claimed cases that have not changed for a long time to the index that the case list reads. |
| `auth.temporary-passwords-v1` | `requires_restore` | Records which passwords somebody else made, and when they end. The previous version would treat them as permanent. Existing passwords stay as they are. |
| `players.recent-visits-v1` | `requires_restore` | Records the last visit of each player once, in batches, for the player list. The previous version would not keep these records up to date. |

Upgrade game nodes before they submit delayed results. A node now stamps
each round when it ends. After the controller retires its first set of
erasure records, it refuses older reports with no timestamp.

Before a rollback, stop Atoll and follow [Restore](#restore) in isolation.
Use a release that honors backup suspension and understands the repository
and every recorded migration.
Initializing the erasure list upgrades the repository marker to format 2.
An older program cannot replay later deletions. Never give it the repository
or a restored data directory, even for the backup taken before the upgrade.
If no compatible release can run the store, keep it offline and repair the
current installation. Reconcile later deletions and holds before admitting
players or staff.

### Go back after a world upgrade

For a compatible change the old template can use the current world. For
an irreversible change (`restore_required`), a failed rollout or a request
to go back halts the rollout and stops the upgraded writers.
The way back through this checkpoint ends when the next rollout of this group starts, including an automatic content rollout.
Read `rollout.recovery` in `group.get`. Follow the
[world recovery steps](../../crates/atoll-control/README.md#recover-a-halted-world-rollout).
Requesting the stop and applying the restore each require `ops.production`
approval, even in development. The node restores each affected world's
verified pre-upgrade checkpoint and starts the old template with its own
service secrets. If a name is missing, set it again in the original network,
environment and group, then plan `group.rollout.rollback` again. The saved
checkpoint stays in place. If the original
writer failed during its final save, the plan asks to use its last verified
local checkpoint instead. **Later changes to those worlds are lost.**

Going back does not undo the erasure of a player. Atoll also removes erased
players from the kept checkpoint. If that copy is damaged, the erasure
deletes it and the rollback stops with `world_checkpoint_invalid`.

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
