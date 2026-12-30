# Replica scaling

The installation that owns the control store runs the replica controller in
`atoll up` and `atoll api serve`. It evaluates demand every five seconds.
An unchanged pass opens no writer. If work is due, a separate transaction for
each group rechecks the policy, live reservations, placement budgets, maps and
generation fences. A successful placement invalidates the admission directory
in the same transaction. The node still owns startup, retry limits, drain and
save. No scaling action can buy a host.

## Choosing a policy

A group has one policy. Omit `policy` on `group.create` to use these defaults.

| Workload | Default |
| --- | --- |
| Lobby, proxy, limbo, survival | One fixed replica |
| Build | Zero warm replicas and a ceiling of one |
| Development | One fixed replica that expires after 30 minutes idle |
| Game, arena | Zero warm replicas and a ceiling of eight |

The bundled proxy and limbo live in the control process independently of game
replica counts. The initial local lobby uses one fixed replica.

Inspect `group.scaling.plan` with the network and group IDs. The read requires
`network.read`. The output includes the current policy and override, target
and reasons, demand by state, healthy and warming counts, affected generations,
capacity before and after placement, blockers and cumulative scale actions.
The incremental cost estimate is zero for known fixed-price hosts and unknown
if host pricing is missing. Freeing a process does not reduce a fixed bill.

Use `group.scaling.set` to replace the policy and optional counter rules
together. The following example keeps one idle replica, budgets twelve extra
seats, and schedules at least four replicas for an event. Supply the two IDs
from the installation. Windows use UTC instants with an inclusive start and
exclusive end. Start the window early enough to cover boot time.

```json
{
  "network_id": "<network>",
  "group_id": "<group>",
  "policy": {"ready_buffer": {"ready": 1, "max": 8}},
  "counter": {
    "unit": "players",
    "minimum": 1,
    "burst": 12,
    "idle_seconds": 300,
    "schedule": [
      {"start": "2027-01-02T18:45:00Z", "end": "2027-01-02T22:00:00Z", "minimum": 4}
    ]
  }
}
```

Choose one positive published counter, such as `players`, `matches`,
`exclusive_rounds` or a custom unit. A plain ready buffer uses player seats.
An attached admission queue requires `players`. Matchmaking rooms also allow
`matches` on arenas or `exclusive_rounds` on game groups. The bundled local
runtime reports `waiting` for a dedicated game with one exclusive round and
no game component. Other runtimes must report their own phase.
A server with `exclusive_rounds` of one takes only its queue and requests that
name the server or its group, never an ordinary login.
The controller adds occupied, reserved, queued and burst units and divides by
the published per-process limit, rounding up. For arenas the smallest live
slot limit caps the published match count. While managed rounds wait,
the connection and participant limits also cap how many minimum-size
rosters fit per arena. Larger rounds can leave fewer seats free than this
estimate assumes. At least one replica is required
for each busy generation, even when work is spread across partially filled
processes. Add the warm pool, apply the larger of the ordinary and scheduled
minimums and clamp to the ceiling. For example, 37 connections, three holds,
eight queued players and twelve burst seats at twenty seats per process need
three loaded replicas and one warm replica. Burst sizing is operator supplied.
Automatic prediction from observed arrival rates and startup percentiles is
future work.

A fixed policy rejects counter rules. Use `group.scale` with a future
`expires_at` for a temporary target, including zero. It takes precedence over
the schedule and warm pool and cannot exceed the policy ceiling. After expiry
the controller resumes policy evaluation. A permanent `group.scale` is the
existing explicit operator action for a fixed group and can intentionally
withdraw an occupied lobby. Automated reductions and temporary overrides
respect the idle protections below. The writes require `network.scale`, a
reviewed plan and the existing production approval where applicable.
`group.reconcile` requests an immediate operator pass. The same operations
are available over REST, the CLI and MCP.

## Development sessions

Use the `dev` template in the `dev` environment with production disabled.
`group.create` accepts `dev_idle_seconds` from 1 to 86400. The default is
1800. To change it, send the new timeout and the group's policy to
`group.scaling.set`. Use a fixed count or a ready buffer with zero warm
replicas. Counter rules and warm pools could reopen expired sessions, so
development groups refuse them.

Each replica has its own timer. A spectator, a player, or a reservation
keeps the session open. An empty test match may keep ticking after the last
player leaves. It can expire too. A gap in health reports restarts the timer.
When the timer expires, the controller requests a graceful drain and updates
the target in the same transaction. The node frees the port and process
budget after exit. The usual checkpoint rules apply to writable worlds.

If a room in `queue.settings.get` names this group and has `matchmaking`
configured, idle expiry turns a positive fixed count into a ready buffer.
It keeps zero servers warm and uses the previous count as its maximum.
An empty room stays asleep across controller restarts. A ready ticket wakes
a server, and the group can sleep again when demand clears. Without a
managed room the controller lowers the fixed count as sessions expire.

Expiry also lowers any active manual target. The adjusted target takes
precedence until its deadline. A fixed count of zero keeps the game closed,
even with waiting players. To allow visits again without keeping a server warm,
use `group.scaling.set` with `"policy":{"ready_buffer":{"ready":0,"max":1}}`.

`group.get` and `group.list` show the timeout and current policy.
`group.scaling.plan` reports pending drains and counts idle expirations in
`events.dev_expirations`. To start a session in a group with a fixed count,
use `group.scale` with `replicas` set to 1.

## Demand handoff

Step 52 can grant seats only against a live destination. A sleeping group is
woken by a queued ticket or a locked roster awaiting placement. A trusted
queue or match allocator calls
`atoll_control::scaling::replace_demand` with a write transaction, network,
group and a complete map of reservation IDs to `DemandTicket` values. The
function is internal to the control installation. Nodes and remote operators
cannot submit demand. Publish changes in the queue transaction. Renew tickets
before their exclusive expiry, omit a key to withdraw it and pass an empty map
to withdraw all demand. Reusing an identical snapshot creates no new revision.

A ticket has one stage, one capacity unit and a positive quantity that fits
one process. A party needs its number of seats in player mode. Use one unit
per match or exclusive round in those modes. Move the same ticket from
`Queued` to `Reserved`. On successful admission, remove its queue entry or
atomically replace its key with the actual seat reservation ID. For player
counters, live seat rows then take precedence over a matching ticket.
Confirmation replaces a hold with occupancy. The runtime sample supplies
a lower bound on total connections. A non-player `Allocated` ticket names
one running instance and generation and protects it even with zero players.

## Safe retirement and recovery

Unfinished starts consume their port and startup budget and never contribute
ready capacity. After 180 seconds without startup progress the controller
requests cancellation and waits for confirmed exit before reusing a slot.
Missing or stale runtime reports make a generation ineligible for automatic
retirement. A normal failed generation requires operator reconciliation after
the node exhausts its retry policy.

Scale-down chooses only healthy ready generations with zero connections,
zero participants, no active game or allocation and no held, uncertain,
occupied or reconnect seats. The default window is five minutes. A reservation
invalidates idle evidence in the admission transaction. A missing sample,
lease gap, generation change or activity restarts the idle window. The
controller requests a graceful drain. The runtime closes admissions, saves
writable worlds and reports the verified checkpoint. The node must confirm
exit before releasing resources. A missing or failed writable checkpoint
blocks replacement pending recovery.

The plan reports warm and healthy replicas, starts awaiting readiness and the
target. Its event counters persist per group. Only committed changes append
`control.scaled` to the outbox. The scaler stores no player identities.

## Scaling from an admission queue

Use `queue.settings.get` with the network ID. Supply the returned revision
as `expected_revision` to `queue.settings.set` along with the network ID
and the entire policy. Set `policy.lobby` to the lobby group that should
wake for new arrivals. An unset lobby leaves the admission line without
a scale target. For each mode, set a unique lowercase Java host and a game
or arena group under `policy.rooms`. Players can connect with a trailing
dot. Omit it from saved hosts. Drain outstanding tickets before changing
destinations, including when correcting a host before the next policy
update or room launch. The default installation keeps its fixed lobby.

Players wait in proxy limbo, where they can see their position and use
`/cancel`. The default policy keeps a disconnected ticket for 30 seconds.
Every 30 seconds spent waiting adds one priority point up to the cap of
255. Each room starts a countdown at `minimum`, shortens it at
`shorten_at` and closes its roster before releasing players.

Read `queue.inspect` for current positions and countdowns. Check
`group.scaling.plan` for the resulting demand and any blocked starts.
The forecast reads the queue in its own transaction with seat state.
A player moving from a ticket to a reservation consumes one unit of
player demand. A warming process can satisfy the replica target while
the proxy continues to wait for readiness.

## Placement across existing hosts

Set the optional `placement` object on `group.create` to require compatible
nodes. For example, a two-replica group can require SSD-backed storage and
access to a private relay, then keep the two processes on distinct racks.

```json
{
  "placement": {
    "required_labels": ["ssd", "relay=private"],
    "architecture": "aarch64",
    "min_disk_bytes": 10737418240,
    "min_network_mbps": 1000,
    "distinct_domain": "rack"
  }
}
```

All fields are optional. Operators set the labels and link speed in the
node configuration. Each eligible agent in this example must report both
required labels and a single rack value such as `rack=east`. No two members
of the group may start in the same rack. A missing or ambiguous rack value
on an existing live replica blocks further placements until it is resolved.
Storage and connectivity labels are operator assertions. The free-space and
link checks compare the last reported measurements to thresholds. They do
not reserve disk or bandwidth.

Multi-node networks and groups with an explicit placement policy require
a heartbeat less than 30 seconds old. A single enrolled host can accept its
initial unconstrained assignments before its first heartbeat. Once a sample
exists, lease expiry prevents new starts and automatic retries. On restart
`atoll up` waits for local inventory before requesting a replacement lobby.
The controller rechecks inventory and reservations during apply. Re-plan if
the selected node or placement conditions change.

The planner rejects pending enrollment, cross-environment and cordoned
hosts. It checks per-host and network CPU and memory ceilings after headroom
and reserves a unique port and the startup peak for each new assignment.
Live, draining and saving processes retain their reservations until the
agent confirms exit. Service on a disconnected node becomes ineligible for
new admissions as its runtime lease expires. Neither a disconnect nor a
timeout transfers ownership of a writable world. After confirmed exit,
a writable replica still needs its previous host and local data. Restoring
onto a different machine requires a separate fenced recovery procedure.

For eligible hosts the planner spreads proxies, Survival and Build replicas
by the number of same-kind processes. High CPU, I/O stalls or low free
memory lower preference. Cached direct template pins break ties before
disposable replicas consolidate on already-used hosts. The planner then
prefers a tighter CPU and memory fit, lower known host price and finally the
lowest node ID. Host purchases are outside the scheduler. Inspect
`group.scaling.plan` for the first placement decision, blocked candidates
and generation-specific actions. An infeasible multi-replica change commits
no starts.

In Studio, select **Server groups** and open the group. **Placement
requirements** lists any explicit policy, including the requirement for
current node inventory. With access to `group.scaling.plan`, the forecast
shows the first proposed start and lets you expand the other node decisions.
A later placement can still block the whole change. In **Scale**, review
the proposed host and any limits in the returned plan. Confirmation stays
disabled on a blocked plan. Resolve the limit, then open a fresh plan to
review the new decision.
