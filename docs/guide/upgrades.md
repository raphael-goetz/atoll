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
   data directory, preferably on another disk. The operations below work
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

A privacy erasure records a backup deadline. Every generation taken before
the erasure is deleted one day before that deadline, even if retention would
keep it. If that would leave no readable generation and backups are enabled,
Atoll takes a new backup first. While that fails, the last ones stay until
about two hours before the deadline. Then they are deleted, and nothing can be
restored until a backup succeeds.

## Restore

Restore needs no running service. Stop Atoll, then restore into an empty or
new directory:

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
Restore refuses a non-empty target, a missing or wrong recovery key, and any
object or file whose digest does not match; it names each problem and leaves
the target empty again. Every persistent world is rebuilt from its
checkpoint.

Writes after the newest generation are lost, so the interval bounds the
recovery point of the store: 15 minutes meets the provisional limit. A world
goes back to its [last checkpoint](#how-current-a-world-in-a-backup-is) in
that generation. The automated
restore drill (`restore_drill_rebuilds_a_destroyed_installation_within_the_limits`
in `crates/atoll/tests/up.rs`) backs up a running installation, deletes it,
restores it, starts it and compares accounts, audit history, blobs and world
checkpoints, and prints the measured time against the provisional 30 minute
recovery time.

## Upgrade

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

### Store versions and migrations

| Check | What happens |
| --- | --- |
| Store format | The store records its on-disk format. A binary refuses to open a store written in a newer format and changes nothing. |
| Table schemas | Each table records its schema version. A table upgrade runs in one transaction; a table newer than the binary is refused. |
| Store migrations | Larger upgrades run in batches. Each batch commits with its progress, so an interrupted upgrade resumes where it stopped when Atoll starts again. A store that records a migration this binary does not know is refused. |

Every store migration declares how to go back:

| Declaration | Going back to the previous version |
| --- | --- |
| `rollback` | Stop the new version and start the old one. |
| `requires_restore` | Restore the backup taken in step 2 with the old version, then start it. |

Persistent worlds follow the same rule: a rollout that changes a world
irreversibly needs the checkpoint recorded before the upgrade to go back.

To roll back, stop Atoll, restore the generation taken in step 2 into a new
directory and start the previous executable with that directory.
