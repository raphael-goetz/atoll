# Control plane v0

The installation catalog from `atoll_auth::registry()` includes the contracts
in [atoll-ops](../atoll-ops/src/control.rs). The authenticated API, remote CLI
and [MCP profiles](../../docs/architecture/ai.md) dispatch the same calls.
See the [API guide](../../docs/api/README.md) for authentication and scope headers.

## Operations

| Grant | Operations | Boundary |
| --- | --- | --- |
| `network.read` | `network.list`, `environment.list`, `node.list`, `template.list`, `group.list`, `group.get`, `instance.list` | Installation or matching network. An exact group grant can get its group and list that group's instances. |
| `network.write` | `network.create`, `environment.create`, `node.register`, `node.cordon`, `template.create`, `template.publish`, `group.create` | Installation or matching network. Network creation requires installation scope. |
| `network.write` | `network.resources.set`, `node.resources.set`, `node.ports.set` | Installation or matching network. [Keep existing reservations covered](../../docs/guide/machine-limits.md). |
| `network.write` | `group.deploy.begin`, `group.deploy.promote`, `group.deploy.cancel` | Installation or matching network. Protected deployments require `ops.production` approval. |
| `network.write` | `group.rollout.begin`, `group.rollout.advance`, `group.rollout.rollback` | Installation or matching network. Protected steps, requested irreversible stops and checkpoint restores require `ops.production` approval. |
| `network.write` and `maps.release` | `map.template.publish` | Installation or matching network, with release access to each source world and its protected regions. |
| `network.read` and `maps.read` | `map.template.get`, `map.template.resolve` | Original map project with read access to each source world and its protected regions. |
| `network.scale` | `group.scale`, `group.scaling.set`, `group.reconcile`, `instance.drain`, `instance.stop` | Installation, matching network or matching group |
| `network.read` | `group.scaling.plan` | Installation, matching network or matching group |
| `network.read` | `node.health` | Installation or matching network |
| `network.read` | `routing.policy.get`, `routing.policy.history`, `routing.policy.validate`, `routing.simulate` | Installation or matching network |
| `network.write` | `routing.policy.publish` | Installation or matching network. A protected environment requires `ops.production` approval. |
| `network.read` | `reservation.inspect`, `reservation.limits.get`, `queue.inspect`, `queue.settings.get` | Installation or matching network |
| `network.write` | `reservation.limits.set`, `queue.settings.set` | Installation or matching network. A protected environment requires `ops.production` approval. |
| `node.assignments` | `node.assignments`, `node.artifact` | Enrolled credential and exact network. Artifact reads require a direct pin of a current running assignment. |
| `node.report` | `node.enroll` | Pre-authorized bootstrap credential for this host and network |
| `node.report` | `node.report`, `node.heartbeat` | Enrolled credential, exact network and assigned lifetimes |

## Review and apply

All writes use the registry's dry-run, plan and apply modes. Review the
impact, then apply with the original input and plan ID. Keep the same
idempotency key for retries. Each receipt confirms a committed change to
desired state or an observation. For scale, drain and stop, track the actual
process through `instance.list`. The node acts on persisted assignments.
The registry's [job queue](../../docs/architecture/operations.md#queue-long-running-work)
is for long-running work performed by a control host worker.

Explicit stops and changes to groups in protected environments require staff
confirmation with `ops.production`. The names `prod` and `production` are always
protected. Mark any other live environment with `production: true` when creating it.

An agent's grants are limited by the issuer's current roles, the delegation
and the installation and scope policies. Only enrolled nodes can poll or report.
For a protected agent request, a staff reviewer in the same scope inspects
`plan.get` and confirms the plan ID and digest through `plan.approve`. The
reviewer needs `plans.read`, `plans.approve`, `ops.production` and the original
operation grant. The agent can then apply the confirmed plan. See the
[review workflow](../../docs/architecture/ai.md#authority-and-review).

Use ordered batches for independent changes. A placement plan binds the
network's desired and observed revisions. If an earlier step changes these
revisions, inspect the committed receipts and replan against the new state.

## Replace one idle lobby

The first deployment workflow supports a read-only Lobby group with one
fixed replica. The serving lobby keeps its original assignment while one
extra process starts on the same node. The extra process needs a second
port and room for its full startup peak. The node and network must also
have enough capacity for the old process and their configured headroom.

1. Publish a new revision of the same template with `template.publish`.
   Keep the same player and participant limits, counters, pack and content
   release. Both revisions must be retained and verifiable. This workflow
   excludes map bindings, writable worlds, active manual overrides and
   changes to a different workload kind.
2. Read `group.get` to find the current revision. Fill in `begin.json`
   with the installation's IDs, both revision numbers and your limits.
   The sample values illustrate the units. Set each limit for your own host.

```json
{
  "network_id": "<network ID>",
  "group_id": "<lobby group ID>",
  "expected_revision": 1,
  "revision": 2,
  "limits": {
    "max_startup_seconds": 120,
    "max_tick_ns": 50000000,
    "max_rss_bytes": 1073741824,
    "min_tps_milli": 18000
  }
}
```

3. With `ATOLL_SERVER` and an authorized `ATOLL_SESSION` configured,
   review the placement and cost before accepting the change.

```sh
atoll ops call group.deploy.begin --input @begin.json --dry-run
atoll ops call group.deploy.begin --input @begin.json --review
```

4. Inspect `group.get` and `instance.list`. The group's `revision` is
   still the serving revision. `canary` identifies the candidate and the
   original generation. Managed routing blocks the candidate even after
   its first Ready report. Scaling pauses for the group until the trial
   ends. The candidate must remain isolated from direct client access.
5. Copy `canary.candidate` and `canary.generation` into `decision.json`
   with the same network and group IDs.

```json
{
  "network_id": "<network ID>",
  "group_id": "<lobby group ID>",
  "candidate": "<candidate instance ID>",
  "generation": 1
}
```

6. Choose one decision. To promote, run
   `atoll ops call group.deploy.promote --input @decision.json --review`.
   To keep the original revision and withdraw only the trial process, run
   `atoll ops call group.deploy.cancel --input @decision.json --review`.

Promotion checks the first Ready transition against the startup deadline
and requires fresh samples from both lifetimes. A reported candidate tick,
resident memory or tick-rate breach while ready sets `canary.halted`.
Later healthy samples cannot clear it. A failed trial process ends the trial
without automatic retries. If the incumbent exits, the trial ends and any
eligible retry uses the original revision. Neither case promotes a candidate.
A local shutdown drains the isolated process before the incumbent. A ready
trial needs fresh empty occupancy evidence before cancellation.
Missing timing or memory evidence prevents promotion. The measurements come from heartbeat samples of the isolated
process. They cannot establish disconnect rates under player traffic.

The admission writer rechecks actual occupancy, reservations, active work
and queued demand. Promotion requires both processes to be empty and
routable once isolation is lifted. It changes the group revision, opens
admission to the candidate and withdraws the old generation together.
The node still has to acknowledge the old generation's exit. To roll back
after promotion, wait for that acknowledgement and start another trial
with the prior retained revision as the target.

Use this isolated trial for an idle lobby. For live traffic, multiple hosts
or writable worlds, use a group rollout.

## Roll out a group

Publish a compatible revision of the group's template. Save the IDs, current
and target revisions and rollout policy in `rollout.json`. These example
limits allow one lost connection per replacement. A managed proxy counts
confirmed socket losses separately from planned switches.

```json
{
  "network_id": "<network ID>",
  "group_id": "<group ID>",
  "expected_revision": 1,
  "revision": 2,
  "settings": {
    "canary": 1,
    "batch": 2,
    "max_disconnects": 1,
    "limits": {
      "max_startup_seconds": 120,
      "max_tick_ns": 50000000,
      "max_rss_bytes": 1073741824,
      "min_tps_milli": 18000
    }
  }
}
```

For writable worlds, add `settings.migration` with `reversible` or
`restore_required`. Verify that the previous revision can open the upgraded
data before choosing `reversible`. Upgrade the control plane first, then the
node agents. Do not roll out writable groups between those steps, including
through automatic content updates. Wait for a current `world_recovery: true`
heartbeat from each owner and start every persistent world on the serving
revision. Each writer goes offline during its restart.
[Verify the chosen backup with the recovery key](../../docs/guide/restore.md#check-the-backup)
before an irreversible change. Back up remote worlds separately.

```sh
atoll ops call group.rollout.begin --input @rollout.json --dry-run
atoll ops call group.rollout.begin --input @rollout.json --review
```

Review overlap budgets and placements before accepting. Follow
`group.get` and `instance.list` using just the network and group IDs.
`atoll up` and `atoll api serve` advance unprotected rollouts automatically.
Use the same two IDs with `group.rollout.advance` for a manual step or
`group.rollout.rollback` to return to the previous revision. See
[rolling deployments](../../docs/architecture/rollouts.md) for the health
gates and the two ways to roll back.

## Recover a halted world rollout

With `restore_required`, a failed upgrade or requested rollback halts once
writers have begun draining. The first step withdraws upgraded writers.
Requesting the stop and applying the restore each require `ops.production`
approval in every environment. **Restoring loses all world changes since
the selected checkpoints.** If the original writer died during its final
save, the rollback plan identifies that writer and asks to restore its last
published local checkpoint. The node verifies it before replacing the world.
A missing or invalid save leaves the rollout halted for repair and retry.

After a completed irreversible rollout, the same worlds must still belong to
the same hosts.
The way back through this checkpoint ends when the next rollout of this group starts, including an automatic content rollout.
If you scaled down, bring the worlds back on their original hosts first.
End any manual scale override or wait for it to expire. A later rollout
refuses the incompatible server program by runtime digest, even if its port,
pack or resource limits changed.

Sign in as the owner. Save the two IDs in `group.json`, replacing both
placeholders.

```json
{"network_id":"<network ID>","group_id":"<group ID>"}
```

1. Run `atoll ops call group.get --input @group.json`. If the rollout is
   still running or completed, run the rollback command below once to
   request the stop. If it is already `halted`, read `rollout.recovery`.
2. Run `atoll ops call instance.list --input @group.json`. Wait until
   each draining writer is `stopped` or `failed`. Check the old revision,
   host and checkpoint of each affected world in the rollback plan.
3. To restore, review the plan and type `apply` at the prompt.

   ```sh
   atoll ops call group.rollout.rollback --input @group.json --review
   ```

4. Repeat the two reads. While `restoring`, each node checks the saved
   bytes, replaces the whole world and starts the old template. The rollout
   becomes `rolled_back` once those writers report ready. Scaling can then
   resume. Use `group.reconcile` for any other replicas still missing.

If the rollout halts again, check `rollout.slots` in `group.get`.

| State | What to do |
| --- | --- |
| `restored` | Leave this world running. Later attempts skip it |
| `waiting_for_capacity` | The host or network could not fit every startup at once. Check the original host and port, then repeat step 3 for the remaining writers |
| `restore_failed` | Read the last transition in `instance.list`. Free space for two copies of the saved world, resolve a writer still holding the lock, or recover the exact saved checkpoint from a trusted copy. Then repeat step 3 |

If the checkpoint or its host is lost, follow the
[coordinated recovery procedure](../../docs/architecture/store-versions.md#before-an-irreversible-upgrade).
The installation backup does not contain remote worlds. Restore a remote
node from its own backup together with the matching controller state.

## Route new arrivals

Read `routing.policy.get` with `network_id`. Revision zero is the built-in
policy. Submit a complete ordered `policy` with the network ID to
`routing.policy.validate` for field diagnostics. To publish, include
`expected_revision` from the last read and follow the review process above.
The [publication transaction](src/routing.rs) compiles the replacement
before advancing the head. All published revisions can be read newest first
through `routing.policy.history`. Use the last returned revision as `before`
for the next page. Restore an older policy by publishing it as a new revision.

Use `routing.simulate` with the network ID and a hypothetical `request` to
inspect a decision. For managed replicas, use the group and instance IDs
from `instance.list` as `group` and `instance`. The control plane reads the
policy and directory in one snapshot. It retains lease evidence for expired
replicas and excludes unconfirmed runtimes. An authenticated runtime can
report a `game_phase` such as `waiting`. A process serving players can still
be waiting for a round to start, so occupancy never determines the game phase.
Simulation leaves admission state unchanged. A selected target grants no seat.

## Inspect and limit admission

Read `reservation.inspect` with `network_id` for current holds, occupancy,
reconnect grants and admission status. The result omits player identities.
Read `reservation.limits.get` with the same input to see the network's caps,
expiry windows and revision. Revision zero uses the defaults.

To change the limits, pass the current revision as `expected_revision` to
`reservation.limits.set`. Review the complete replacement in the plan before
applying it. For example, this network permits up to 60 participants and
12 spectators, subject to a combined maximum of 64 connections.

```json
{
  "network_id": "net_01J00000000000000000000000",
  "expected_revision": 0,
  "limits": {
    "participants": 60,
    "spectators": 12,
    "connections": 64,
    "hold_seconds": 30,
    "reconnect_seconds": 30,
    "replay_seconds": 86400
  }
}
```

Set a cap to zero to close admission for that category. Keep
`hold_seconds` positive to allow time for the destination to confirm arrival.
Set `reconnect_seconds` to zero to disable new reconnect grants. The display
maximum on the Java server list has no effect on seat availability.

`replay_seconds` is the replay window for request IDs. It defaults to 86400
(24 hours) when omitted, must be at least 60 and at least `hold_seconds`.
Within the window, repeating a committed request ID returns `Replay` and
never starts a second move or allocation. A request ID is a ULID, so the
authority reads its age from the ID itself. An ID dated before the window,
or more than five minutes ahead of the control clock, is refused with
`request ID outside the replay window` and nothing is applied. Check the
earlier outcome, then retry with a new ID. Each committed allocation deletes
a small batch of expired receipts, so no maintenance job is needed. The
refusal floor never moves back. Lengthening the window or stepping the clock
back cannot readmit an ID whose receipt was already deleted.

## Queue admission and mode selection

Read `queue.inspect` with `network_id` for current positions, age, readiness,
connecting seats, reconnect grace and locked rosters. A ticket ID correlates
these views without exposing player or session identities. Use
`queue.settings.get` for the policy and its revision. Plan and apply
`queue.settings.set` with a complete policy and the reviewed revision.

```json
{
  "network_id": "net_01J00000000000000000000000",
  "expected_revision": 0,
  "policy": {
    "capacity": 4096,
    "aging_seconds": 30,
    "grace_seconds": 30,
    "update_seconds": 1,
    "priorities": {"network.priority": 2},
    "lobby": "grp_01J00000000000000000000001",
    "rooms": [{
      "host": "duels.example",
      "group": "grp_01J00000000000000000000002",
      "minimum": 2,
      "shorten_at": 4,
      "capacity": 4,
      "countdown_seconds": 20,
      "short_seconds": 5,
      "matchmaking": {
        "revision": 1,
        "teams": 2,
        "team_size": 1,
        "capabilities": ["java", "velocity"],
        "prepare_seconds": 30,
        "round_seconds": 600
      }
    }]
  }
}
```

Set `announce_games` to `false` if a lobby should not tell arriving players
which games are open. Set `player_commands` to `false` to leave `/play`,
`/lobby` and `/hub` to the servers. Both are `true` by default, and the stored
row holds them only when they are `false`. Without the commands, nothing is
announced either.

Leave `lobby` unset for ordinary policy-selected fallback. Set it to a
player-counted lobby to publish ready waiting demand even at zero replicas.
A mode selects a distinct game or arena group by exact host. Each room has
its own capacity. Drain tickets before replacing rooms or destinations.
The forecast transaction counts each ready ticket once, replacing it with
its actual reservation during a move. A failed hold restores queued demand.

A ticket takes the largest trusted permission boost at attachment. It gains
one point per aging interval, up to 255 total. Older arrivals win ties.
Zero aging disables the boost over time. Zero grace disables reconnect
restoration. A disconnected ticket keeps its order during grace and takes
no place in the live ranking until it reattaches. The bundled edge batches
lease renewals every second. An abandoned attachment expires after 30 seconds
plus grace, subject to outstanding reservation deadlines.

Ready population starts and shortens the countdown. Dropping below the
minimum cancels it. When time runs out the room closes and publishes the
ordered ticket roster. Without `matchmaking`, only a solo room transfers
automatically. A departure invalidates the roster. After 60 seconds without
allocation a managed matching room reopens with its tickets intact. A plain
waiting room expires the frozen tickets.

### Managed matchmaking

A managed proxy checks each room once per second. It rechecks party membership
against the revision captured at enrollment, then selects the oldest feasible
combination of whole parties and solo players. A revision mismatch requires
the party to rejoin. Configure at most 16 seats per match. A room can wait
for more candidates than a single match requires. The bounded search defers
an incompatible roster with a reason visible in `queue.inspect`. The tickets
keep their original arrival times. `seed` breaks team ties and `friendly_fire`
pins the gameplay policy to the resulting claims.

For ranked modes, for example, set `rating` to
`{"initial":50,"increment":25,"every_seconds":10,"maximum":500}` and
`max_latency_ms` to the required ceiling. The host must provide the selected
ladder and latency measurements through the [proxy](../atoll-proxy/README.md).
Without them a ranked ticket is deferred.

Use a game group with an explicit `waiting` report for an exclusive round or
an arena group with match management for shared slots. Select the matching
`exclusive_rounds` or `matches` counter for round-based scaling. A pending
creation consumes capacity before any players transfer. The allocator prefers
a busier compatible arena with room for the entire roster.

`queue.inspect.matches` follows each lease through preparation, transfer,
start, running and closure. An arena must acknowledge the assigned revision,
map, generation and slot before any seat is offered. Each player receives an
individual one-use offer for an already charged seat. The match starts only
after all players have confirmed arrival and the runtime acknowledges start.
Until then a confirmed arrival keeps the original ticket and cannot enter
another mode. If startup fails, returning players keep their queue age.
Cancellation invalidates outstanding offers immediately. Failed preparation
releases unconfirmed holds, retains ambiguous arrivals for reconciliation,
and closes the slot, including late successful creates. Reconnecting within
the seat grace window preserves the original slot and team. Ended rounds
release their slot once the arena acknowledges closure. Standalone edges
reject matchmaking settings because they lack managed membership and slot
authorities.

## Bring up a desired group

These steps describe the control API. Remote enrollment is experimental.
Step 3 needs files already in the store. No operation publishes the server
executable and configuration for a second machine. Use the
[integrated node](../atoll-node/README.md#integrated-node) for playable groups.

1. Create a network with a unique name and a `budget` in `cpu_millis` and
   `memory_mib`. One CPU is 1000 units. Optional `headroom` uses the same
   units. Include the returned `network_id` (the network's `id`) in subsequent
   calls. Create its deployment environment by name. This registers a deployment
   target independently of Kraken's publication heads.
2. Issue a network-scoped Node credential through `token.create` with the two
   node grants. Register its non-secret `credential_id`, a unique host name,
   `capacity`, optional `headroom` and inclusive `ports` intervals with
   `first` and `last`. Optionally include `monthly_cost_cents` in euro cents.
   For [two-stage enrollment](../atoll-node/README.md), also supply the
   deployment `environment` and a distinct bootstrap `enrollment_id`.
   Pending hosts cannot accept placements. A cordon blocks new placements
   and automatic replacements. Existing assignments continue to run.
3. Create a named template. The executable, configuration and optional
   artifacts must be in the control store's blob service. Publish with `template_id`
   and a `manifest` containing the BLAKE3 pins `runtime_digest` and
   `configuration`, Java `protocol` 779, `distro`, `resources` and `capacity`.
   Every revision is retained. Include [control's retained blobs](src/repository.rs)
   and each network's Kraken roots in any GC job. Staging and artifact transfer
   use the published direct pins. The node retrieves only missing objects.
4. Use the template ID and one-based revision to create the group. For example,
   the following input assumes the network, environment and template exist.
   Replace the synthetic IDs with the IDs from the preceding calls.

```json
{
  "network_id": "net_01J00000000000000000000000",
  "name": "hub",
  "environment": "dev",
  "kind": "lobby",
  "template_id": "tpl_01J00000000000000000000000",
  "revision": 1,
  "policy": {"fixed": {"replicas": 1}}
}
```

[Manifest validation](src/manifest.rs) checks the selected profile, world
policy, required capabilities and artifacts. The initial profiles are proxy,
limbo, lobby, game (also minigame), arena, build, survival and dev. The default
world policy is `read_only`. Build and survival require `writable`. Game and
arena also support `copy_on_write`. A `content_release` names an immutable
content release in this network with a matching distro or the default target.
Explicit `game`, `pack` and `map` digests must match any corresponding named
release outputs. The published `capacity` defines the limits for `players`,
`matches`, `exclusive_rounds` and named `custom` counters. Both group and runtime
assertions must match these limits.

The local runtime advertises `capacity.players` as its connection limit,
including spectators. Set `capacity.custom.participants` and
`capacity.custom.spectators` for independent role limits. Each role can use
the total connection capacity by default. A zero role limit closes that role.
Occupancy can be zero or unknown. A zero connection limit advertises no seats.

## Deploy a reviewed map

Use [map template publication](src/maps.rs) to append a template revision.
Pass the usual publication input under `template` and omit `template.manifest.map`.
Direct map digests cannot supply the reviewed world a node needs.
Use the `arena` distro or a `dev` server with match slots. The plan checks
the delivery limits and requires 1 to 128 overworld starts. If the map still
has Anvil regions, open it in Build, save it and publish the new revision.
Build opens worlds from Minecraft 1.21.11 on. Open and save an older one in a
newer Minecraft first and import it again. The refusal names the map and its
release. A variant that is damaged or cannot be delivered is skipped with a
warning in the log as long as another one fits.

Set `sources` to an array of allowed map variants. Each entry has a `map` ID
and a `selector` such as `{"channel":"production"}` or `{"release":"<release ID>"}`.
Set `roster.players` to the required player count, `roster.teams` to counts by
team ID and `roster.capabilities` to subsystems available on the target distro.
The roster must fit both the connection and participant limits. The node
must report the capabilities required by its assigned map and template.
The [world resolver](../atoll-world/src/allocation.rs) selects the smallest
compatible release that fits these requirements and the template's runtime,
game, pack and registry pins. Call `map.template.get` with `network_id`,
`template_id` and `revision` to inspect the contract, or `map.template.resolve`
with the same input to preview the current choice.

Promotion and rollback check future allocations for every group using the
channel, including groups scaled to zero. A production consumer requires
staff confirmation even if the channel has a different name. Each start
resolves the selectors again and writes its concrete map pin atomically with
the assignment. Polls keep returning that generation's original `manifest.map`
until the node confirms exit. A restart gets a fresh generation and selection.

For these assignments the trusted host calls `MapStore::prepare_instance`
with the assigned instance ID, generation and a `MapRuntime` adapter before
reporting `ready`. A ready heartbeat requires both a valid, accepting runtime
report and a verified map pin for this generation. The adapter owns the
private world and must finish loading each spawn. The in-memory adapter
exercises this contract in [the allocation test](tests/all/maps.rs). Engine mounting
is a separate integration.

## Reconciliation and cost

Each group has one externally tagged [policy](src/model.rs). Set
`{"fixed":{"replicas":2}}` or `{"ready_buffer":{"ready":1,"max":4}}`.
The latter uses ticket demand, observed load and a ready buffer capped at
`max`. The v0 bound is 4096 replicas per group. `group.scale` takes
`network_id`, `group_id` and `replicas`. Supplying a future UTC `expires_at`
temporarily overrides the policy. Without an expiry it changes a fixed policy
and clears its override. Ready-buffer overrides always require an expiry.

Group creation and scaling reconcile in the same commit. Both `atoll up` and
`atoll api serve` recheck the [scaling policy](../../docs/architecture/autoscaling.md)
every five seconds. Use `group.scaling.set` to configure the counter, schedule
and stabilization window. Inspect the target in `group.list` and its reasons,
demand and projected changes in `group.scaling.plan`. Use `group.reconcile` for
an immediate operator pass after resolving a failed generation.

[Placement](src/planner.rs) considers every group's nonterminal reservations.
It scans eligible hosts in stable ID order, assigning the first free port.
Each profile reserves the full `resources.startup` peak through starting,
then `resources.steady` through exit. Both node and network budgets include
headroom. Draining and saving hold their port and resources. A stale report
can neither free resources nor add routable capacity.

The plan's `impact.changes` includes the target, generation-specific actions,
before and after capacity, blocked steps and incremental monthly cents.
Only free ready instances contribute ready capacity. A blocked request shows
the feasible prefix for diagnosis and fails apply atomically. Fixed host
charges stay constant when processes start or stop. Affected hosts with no
price produce an unknown estimate. V0 never purchases or terminates a host.

## Contract for the node agent

Use [Poll, Assignments and Work](src/queries.rs) and [Report](src/commands.rs)
as the Rust wire types. Authenticate as the node on both operations.

1. Poll with `network_id`, `node_id` and optionally `after`. On startup, omit
   the cursor to receive a complete snapshot. A matching cursor returns
   `unchanged: true`. Otherwise replace the local snapshot, including when
   the assignment list is empty. Persist the returned snapshot generation
   only after processing all assignments. Advertise `world_recovery: true`
   in both polls and heartbeats if the agent enforces checkpoint instructions.
   Without it, a poll omits only writers that require such an instruction.
2. Key each child by instance ID and process generation. For `run`, adopt
   an existing matching process or reserve the assigned port, verify the
   pinned manifest and start once. Never infer a new lifetime from a new
   poll cursor. The cursor also advances on other changes in this network.
3. Plan and apply a report with `network_id`, `node_id`, `instance_id`,
   process `generation`, `phase` and a short `reason` code (1–48 lowercase
   ASCII letters, digits, hyphens or underscores). On conflict, refresh the
   snapshot and replan against the current instruction. The controller records
   the time. Repeating the same observation adds no duplicate transition.
4. The controller records pending and assigned. Report preparing, starting,
   then ready. Ready and allocated can alternate. On drain, close admissions,
   finish work and report draining. On stop, cancel an unfinished start or
   shut down the process. Report saving for checkpoints and stopped only
   after exit. Failed means launch failed or abnormal exit was confirmed.
   Terminal generations disappear from polls and remain in `instance.list`.
   A failed run can request `restart: true`. If its startup peak still fits
   and retry policy allows, control atomically assigns a fresh generation
   on the same host and port. The new `restarts` count and `observed_at`
   timestamp preserve backoff across reconnects. An operator reconciliation
   after terminal failure resets the count, and so does the heartbeat of a
   server that has been ready for ten minutes without a break. A failure
   with `port_busy` before the process started raises `port_tries` instead
   and leads to another port, three times in a row at most. The terminal
   transition retains the runtime's `outcome` when available. A saved outcome
   includes the verified checkpoint digest and the world writer generation,
   which can differ from the process generation. A forced exit without a
   receipt provides no evidence of a successful save.
5. To move a replica, cordon its source, drain and confirm exit, then reconcile
   its group. A replacement reuses a retired logical replica with a higher
   generation. The network, group and published manifest remain unchanged.
   Explicit shutdown leaves the group's policy intact. Scale down to reduce
   the desired count permanently.

For routing, combine the current `instance.list` entry and `node.health`
history with [`Instance::routable_runtime`](src/health.rs). This checks
the latest sample for the assigned node, an active run instruction and
matching generation, a ready or allocated lifecycle, a reachable endpoint
and an authenticated engine report with known, available capacity. The
sample must follow the latest transition and expires after 30 seconds.
The [runtime report](src/runtime.rs) includes the effective release,
capabilities, occupancy and bounded engine metrics. Routing still owns
reservations and admission.

The [fake-node acceptance tests](../atoll-ops/tests/all/control.rs) exercise
restart, concurrent plans, node isolation and migration through the registry.
The [delegation test](../atoll-auth/tests/all/control.rs) covers staff review of
production scale, drain and stop plans and withdrawal of the agent's project grant.
The [pure tests](tests/all/reconcile.rs) cover startup, headroom and override timing.
