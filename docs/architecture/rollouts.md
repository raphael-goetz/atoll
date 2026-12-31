# Rolling deployments

A rollout moves every replica of one group from its serving template
revision to another retained revision of the same template. It is stored on
the group (`group.get` shows `rollout`) and advances only through registry
operations. Each call evaluates one step from the stored state and the latest
observations, then commits it with its receipt and audit record. Plan any
call first to see the batches, placements, blocked steps and cost without
changing anything.

| Operation | Grant | Effect |
| --- | --- | --- |
| `group.rollout.begin` | `network.write` | Check compatibility, cut the canary and batches, start the canary |
| `group.rollout.advance` | `network.write` | Check health gates, retire or drain replaced replicas, start the next batch, finish, or roll back on a failed gate |
| `group.rollout.rollback` | `network.write` | Roll back a deployment. On a halted world upgrade, replace the worlds with their recorded checkpoints and start the previous template |

`atoll up` and `atoll api serve` check running groups every five seconds.
The store owner previews each group independently and submits changes as
`group.rollout.advance` through the same plan and apply path. A waiting
group generates no plan or receipt. A changed plan is retried on a later
pass. The worker resumes from persisted state after a restart.

Protected environments require `ops.production` approval for every operator
step. Use a reviewed `group.rollout.advance` there. The worker leaves these
steps pending. Authenticated health and exit reports still record failures
and initiate rollback in their own transactions.
Scaling for the group pauses while a rollout runs, is halted or restores
worlds. A restore requires `ops.production` approval in every environment. The
single-lobby trial in the [control plane guide](../../crates/atoll-control/README.md#replace-one-idle-lobby)
remains available for isolated, empty candidates.

## Compatibility

`group.rollout.begin` rejects a target revision before anything starts when:

- it belongs to another template, is missing, or any pinned artifact of either
  revision fails verification;
- the Java protocol, world policy or capacity limits differ (seat accounting
  depends on identical limits);
- the group is a proxy or limbo group, which use planned listener replacement;
- a writable world does not declare its migration as `reversible` or
  `restore_required`;
- any replica is not ready on the serving revision, a lobby canary is pending
  or a manual override is active.

Content releases, packs and configuration may change between the revisions.

## Live content

A group following a Kraken environment can use `strategy: live`. The
[compatibility rules](content-delivery.md#which-changes-are-live) apply to
the whole release. When the group needs a replacement, `rollout.reason`
explains why. The same reason appears in `node.live` and in Studio under
**Content**, **More actions**, **Versions**, **Servers using this version**.

Live batches reuse each instance ID, generation, connection and writer.
There is no surge, drain or checkpoint. Each slot waits for an authenticated
report of the target release from that generation, then for the usual
health gates. The time limit starts with the batch. A rejection or failed
gate requests the previous pin on every started slot. A canceled update
can already be queued on a server, so the rollback also waits for fresh
confirmation. A switch hands over no secrets, because the process keeps the
ones it started with. The replacement procedures below apply to the other
strategies.

A server that waits for its batch and stops or restarts ends the rollout as
`interrupted`. That says nothing about the release, so a following group
starts it again.

Sometimes a server cannot apply the previous release either. The status then
stays `rolling_back` until `settings.limits.max_startup_seconds` have passed
since the rollback began. Control drains that server, and the status becomes
`restore_failed`. After it has exited, `group.reconcile` starts a new one on
the previous revision. To end the wait sooner, plan `instance.drain` for the
server. A second `group.rollout.rollback` is refused in both states and names
the next step.

## Batches

Replicas are ordered round robin across hosts. The first `settings.canary`
replicas form the canary batch. Later batches hold `settings.batch` replicas
each, so every batch spans hosts where possible. The next batch starts only
after every slot of the current batch is done.

## Read-only and copy-on-write groups

These groups surge. For each slot:

1. A replacement starts on the target revision, preferably on the replaced
   replica's host, otherwise on any eligible host. The planner charges its
   startup peak and the overlap with the old replica against node and network
   budgets. An infeasible placement blocks the step with the limiting
   resource and commits nothing.
2. The replacement must report Ready within `max_startup_seconds` of its
   assignment, become routable, and report non-zero tick and memory samples
   within `max_tick_ns`, `max_rss_bytes` and `min_tps_milli`. Replacements
   take real traffic while they are measured. Every advance rechecks the
   replacements from earlier batches as well. If set, `settings.max_disconnects`
   caps the cumulative confirmed socket losses per replacement generation.
   The managed seat authority counts each loss once, including edge loss,
   and excludes planned seat releases. Zero fails on the first loss.
3. The old replica is then withdrawn. A game or arena replica that still
   hosts a match is first marked retiring: routing treats it as draining, so
   it admits nobody new, but its instruction stays `run` and the match ends
   on the original revision. Unknown match evidence counts as an active match.
4. While the old replica still runs, the proxy moves its lobby
   players, and players of a game still waiting for its match, to another
   ready replica of the same group through the normal switch path. Each move
   reserves a seat at the destination and releases the old seat only after
   the destination confirms the player. The controller waits for a fresh
   zero connection count, no live seat charges and no active match before
   sending the node a drain instruction. If no destination is eligible,
   existing players can continue on the retiring replica.
5. The slot is done when the node confirms the old lifetime's exit.

Ready capacity never drops below the original replica count during a
surge, because an old replica drains only after its replacement passed.

## Writable worlds

Build and survival groups are upgraded in place. Start every persistent
world on the serving revision first. Each world keeps a single writer.

1. The controller checks that the whole batch can restart. It reserves
   each writer's port and the target startup peak through the handoff.
   The old writer drains, finishes its player and chunk writes and
   publishes a checkpoint.
2. Only after the node reports the old generation stopped with a verified
   `saved` outcome does the controller assign the next generation on the
   same host with the same instance ID. It records the checkpoint generation
   and digest in the slot and checks placement again. If another program
   holds the port, the node waits up to 20 seconds from assignment before
   asking for a spare on that host. This counts toward `max_startup_seconds`.
   The integrated proxy follows a port change. Update any static proxy
   configuration that still points to the old port.
3. The owning node locks the stopped world, checks the writer generation
   and manifest, and compares the files of both the world and the
   checkpoint with the recorded digest. For `restore_required`, it keeps
   one independent copy under `data/rollout-checkpoint` beside the live
   world. A later irreversible upgrade replaces that copy. Ordinary
   checkpoint rotation leaves it alone. Installation backups include the
   local node's copy. Back up remote worlds separately. The
   [erasure of a player](privacy.md#managed-worlds) also cleans this copy and
   records its new digest for the rollback. The node excludes
   retained and staging directories from `instance.files`.
4. The new generation passes the same health gates.

Players of the world fall back to a lobby or limbo while the writer
restarts. A writer that stops without a verified final save halts the
rollout before the new revision starts. An approved rollback verifies
and restores the last published checkpoint on the original host. A missing
or corrupt checkpoint leaves that writer offline for repair and retry.

## Rollback

A rollout rolls back automatically when:

- a heartbeat reports a ready replacement above its tick or memory budget or
  below its tick rate; the breach is handled in the same transaction as the
  observation, so later healthy samples cannot clear it;
- a replacement fails or exits; if another program took its port before the
  server started, it first gets up to three more tries with other ports;
- `group.rollout.advance` finds a missed startup deadline, missing health
  evidence past that deadline, excess disconnects or a writer stopped
  without a checkpoint.

`group.rollout.rollback` does the same on request. The group keeps its
previous revision. Replacements that are ready drain, and their lobby players
move back to the previous revision. Unready replacements stop. Retiring
replicas admit again. When a surge already withdrew serving capacity,
`rolling_back` restores the previous revision one replica at a time
before retiring the remaining upgraded replicas. Active matches still
finish first. Inspect `rollout.failure` for the first failed gate and
affected lifetime.

For a `restore_required` migration, rollback halts once a drain has begun.
Both a requested stop and the restore require `ops.production` approval
in every environment. Wait for all draining writers to exit. Review and apply
`group.rollout.rollback` on the halted group. **All world changes since
the recorded checkpoints are lost.** The controller reserves the previous
template on each original host, with the same 20-second preference for
the writer's port as during an upgrade. The node verifies the saved
checkpoint, stages the world and a new checkpoint copy, then exchanges the
directories atomically. The writer generation counter never goes backwards.
Only then does the node launch the old template. Scaling stays paused until
all restored writers report ready. Each plan lists the writers that can
start within the current budget. When a batch finishes with failures or
writers still waiting for capacity, the rollout halts again. Review
`group.rollout.rollback` for the remaining writers. It skips worlds already
back in service. The integrated node holds the backup lock through the
controller's acknowledgement of restoration. A withdrawn copy checks for
cancellation between files and chunks. Only its own successor waits for
the copy to exit.

After a completed reversible rollout, begin another rollout to the previous
revision. After a completed irreversible rollout, use the
[halt and restore procedure](../../crates/atoll-control/README.md#recover-a-halted-world-rollout)
while the recorded rollout, worlds and owners still match. Later rollouts
carry the incompatible revisions forward. They reject a return to one of
those revisions and to any other revision with the same runtime digest.
To return to one, use the [coordinated backups](store-versions.md#before-an-irreversible-upgrade)
taken before the upgrade.

## Limits

- The disconnect gate measures counts from the managed seat authority.
  Standalone proxy sessions and local restart recovery are outside that count.
- A writable world is unavailable to its players while its writer restarts.
- Upgrade the control plane first, then the node agents. Pause writable
  rollouts throughout. Before the first drain the controller requires a
  fresh heartbeat advertising checkpoint support from every owner. It
  checks each later batch again. A poll without support still receives
  unrelated assignments. Allow space for one retained copy and, during restore,
  two more copies of the saved world. Restore requires a Linux or macOS
  filesystem that supports atomic directory exchange.
