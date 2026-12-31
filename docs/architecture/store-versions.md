# Store versions and upgrades

This page says what an upgrade changes in the data and when you can go back.
The steps are in [Update Atoll](../guide/upgrades.md). What a new version
changes for you is in the [release notes](../guide/release-notes.md).

## Checks at the start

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
| `discord.drop-unverified-links` | `requires_restore` | Deletes the [unverified Discord links](../guide/release-notes.md#players-link-discord-again). |
| `control.world-recovery-v1` | `requires_restore` | Protects restored writer states and the history of incompatible server revisions from older controllers. |
| `privacy.private-event-audiences` | `requires_restore` | Removes actor identifiers from private events. Replay requires the original live receipt. Case and appeal retries no longer keep a second copy of the conversation. |
| `privacy.erasure-replay` | `requires_restore` | Prevents older hosts from opening a store that needs erasure replay and review. Restore records this marker before publishing the directory, also for a backup from before the upgrade. |
| `moderation.unresolved-cases-v1` | `rollback` | Adds open and claimed cases that have not changed for a long time to the index that the case list reads. |
| `players.recent-visits-v1` | `requires_restore` | Records the last visit of each player once, in batches, for the player list. The previous version would not keep these records up to date. |
| `auth.temporary-passwords-v1` | `requires_restore` | Records which passwords somebody else made, and when they end. The previous version would treat them as permanent. Existing passwords stay as they are. |
| `auth.staff-recipients-v1` | `requires_restore` | Indexes staff who can reply or issue sanctions by network, in batches of 100 accounts. Older hosts would leave stale references after role changes or account erasure. |
| `kraken.reverse-references-v1` | `requires_restore` | Rebuilds **Used by** from live entry revisions in batches of 100, including on first startup after restoring an older backup. Earlier writers would leave the index stale. |

Upgrade game nodes before they submit delayed results. A node now stamps
each round when it ends. After the controller retires its first set of
erasure records, it refuses older reports with no timestamp.

Before a rollback, stop Atoll and follow [Restore](../guide/restore.md) in isolation.
Use a release that honors backup suspension and understands the repository
and every recorded migration.
Initializing the erasure list upgrades the repository marker to format 2.
An older program cannot replay later deletions. Never give it the repository
or a restored data directory, even for the backup taken before the upgrade.
If no compatible release can run the store, keep it offline and repair the
current installation. Reconcile later deletions and holds before admitting
players or staff.

## Before an irreversible upgrade

Pause writable group rollouts, including automatic deployments from Kraken.
Upgrade the control plane first, then the node agents. Wait for a fresh
`node.health` sample with `world_recovery: true` from every owner before
resuming writable rollouts. An older agent can supervise other servers but
cannot start a writer that needs a checkpoint instruction.

Bring every server executable to this version before you build a pack with
furniture. An older server refuses packs that this version builds.

Servers on a remote machine keep running while you update its node. Restart
them afterwards. As soon as a part has a chat command, an older server beside
a newer node gets no network values and takes no clicks.

**A remote world needs its own backup.** The installation backup covers
only the local node. Stop admissions and drain the remote writers before
taking the installation backup. Save each remote node's data and ownership
records at the same recovery point, including its cursor and each world's
checkpoint. Keep the writers stopped until the copies are complete. Test
recovering the installation and those nodes together in isolation before
upgrading. A node refuses a controller behind its cursor. Never delete the
cursor to force a remote node to accept an older assignment.

## Go back after a world upgrade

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
