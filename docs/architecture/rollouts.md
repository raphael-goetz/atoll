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

Protected environments require `ops.production` approval for every step.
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
   take real traffic while they are measured.
3. The old replica is then withdrawn. A game or arena replica that still
   hosts a match is first marked retiring: routing treats it as draining, so
   it admits nobody new, but its instruction stays `run` and the match ends
   on the original revision. Unknown match evidence counts as an active match.
4. Once no match is active, the old replica drains. The proxy moves its lobby
   players, and players of a game still waiting for its match, to another
   ready replica of the same group through the normal switch path. Each move
   reserves a seat at the destination and releases the old seat only after
   the destination confirms the player. The server finishes once empty or
   after its drain grace period.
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
   digest are recorded in the slot. The node fences lifetimes by generation,
   so two writers never run for one world.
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
- `group.rollout.advance` finds a startup deadline missed or a writer
  stopped without a checkpoint.

`group.rollout.rollback` does the same on request. The group keeps its
previous revision. Replacements that are ready drain, and their lobby players
move back to the previous revision. Unready replacements stop. Retiring
replicas admit again. Replicas that already drained are restored by normal
reconciliation on the previous revision.

A writable world whose new generation already started under a
`restore_required` migration halts instead. Restore the recorded checkpoint,
then confirm with `group.rollout.rollback` to resume scaling. After a
completed rollout, return by beginning another rollout to the previous
revision, which stays retained.

## Limits

- Health gates use absolute limits from heartbeat samples. Disconnect rates
  under player traffic are not part of the gates yet.
- Rollouts advance when `group.rollout.advance` is called. Breaches and
  failed replacements roll back without that call.
- A writable world is unavailable to its players while its writer restarts.
