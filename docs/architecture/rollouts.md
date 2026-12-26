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
| `group.rollout.rollback` | `network.write` | Restore the previous revision of a running rollout, or confirm the checkpoint restore of a halted writer upgrade |

`atoll up` and `atoll api serve` check running groups every five seconds.
The store owner previews each group independently and submits changes as
`group.rollout.advance` through the same plan and apply path. A waiting
group generates no plan or receipt. A changed plan is retried on a later
pass. The worker resumes from persisted state after a restart.

Protected environments require `ops.production` approval for every operator
step. Use a reviewed `group.rollout.advance` there. The worker leaves these
steps pending. Authenticated health and exit reports still record failures
and initiate rollback in their own transactions.
Scaling for the group pauses while a rollout runs or is halted. The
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
explains why. The same reason appears in `node.live` and on Studio's
Releases page.

Live batches reuse each instance ID, generation, connection and writer.
There is no surge, drain or checkpoint. Each slot waits for an authenticated
report of the target release from that generation, then for the usual
health gates. The time limit starts with the batch. A rejection or failed
gate requests the previous pin on every started slot. A canceled update
can already be queued on a server, so the rollback also waits for fresh
confirmation. The replacement procedures below apply to the other strategies.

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

Build and survival groups are upgraded in place, one writer at a time:

1. The old writer drains, coordinates its final player and chunk writes and
   publishes a checkpoint.
2. Only after the node reports the old generation stopped with a verified
   `saved` outcome does the next generation start, with the same instance ID,
   port and host, on the target revision. The checkpoint generation and
   digest are recorded in the slot. The controller checks port availability,
   the full startup peak and placement constraints again. A blocked restart
   waits for capacity on the original host.
3. The new generation passes the same health gates.

Players of the world fall back to a lobby or limbo while the writer
restarts. A writer that stops without a verified checkpoint rolls the
rollout back without starting the new revision.

## Rollback

A rollout rolls back automatically when:

- a heartbeat reports a ready replacement above its tick or memory budget or
  below its tick rate; the breach is handled in the same transaction as the
  observation, so later healthy samples cannot clear it;
- a replacement fails or exits;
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

A writable world whose new generation already started under a
`restore_required` migration halts instead. Wait for every upgraded writer
to exit, restore the recorded checkpoint on its owner, then confirm with
`group.rollout.rollback` to resume scaling. The confirmation records the
operator's assertion. It does not copy data. After a
completed rollout, return by beginning another rollout to the previous
revision, which stays retained.

## Limits

- The disconnect gate measures counts from the managed seat authority.
  Standalone proxy sessions and local restart recovery are outside that count.
- A writable world is unavailable to its players while its writer restarts.
