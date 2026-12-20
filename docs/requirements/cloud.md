# Control plane, nodes and operating cost

Steps refer to `raphael-goetz/atoll/docs/ROADMAP.md`. Under `raphael-goetz/atoll/docs/architecture/crate-map.md`, `atoll-control` decides what should run and `atoll-node` supervises processes. The [runtime](runtime.md) reports what is running. [Network](network.md) owns live session and seat transactions. [Platform](platform.md) covers the single-binary installation and shared security controls.

A group is a set of replicas governed by one template revision, placement policy and scaling policy. An instance is one replica with an identity and generation that survive controller restarts. A new process lifetime gets a new generation.

## Desired state and reconciliation

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CL-001 | MUST | Persist desired networks, environments, nodes, groups, templates and assignments separately from observed instance status. | Create and scale a group, restart control and verify that stale observations cannot overwrite desired state. | 9, 14 |
| CL-002 | MUST | Publish immutable template revisions pinning the runtime digest, distro, configuration, content, game, pack, map and resource profile where applicable. | Change a group reference and verify that existing instances retain their original manifest and all referenced artifacts remain resolvable. | 14, 60, 62, 77 |
| CL-003 | MUST | Reject a deployment before scheduling if its protocol, runtime capabilities, world policy or content dependencies conflict. | Plan a writable survival map on a read-only distro and a release with a missing pack and check actionable errors and zero starts. | 14, 23, 60 |
| CL-004 | MUST | Reconcile create, scale, drain and stop requests idempotently against persistent assignments and current generations. | Reapply an unchanged group, interrupt the controller between assignment and acknowledgement and count the processes after recovery. | 14, 15, 16 |
| CL-005 | MUST | Expose pending, assigned, preparing, starting, ready, allocated, draining, saving, stopped and failed states with transition times and reasons. | Exercise normal, failed and cancelled starts and reject invalid transitions and late reports from a previous generation. | 14, 15, 16 |
| CL-006 | MUST | Model capacity in players, matches, exclusive rounds and named custom units with one authoritative limit per counter. | Vary the units and reject disagreements among template, runtime and admission limits before exposing capacity. | 14, 16, 52, 54 |
| CL-007 | MUST | Provide a side-effect-free plan for scaling, drains and rollouts showing affected instances, capacity changes, blocked steps and incremental monthly cost. | Compare the plan with observed changes for a feasible rollout and an over-budget request, marking missing price inputs as unknown. | 14, 58, 60, 71 |

## Agent and runtime supervision

The engine exposes shutdown and save paths in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/lib.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/server/mod.rs`. Process supervision and placement belong to the node agent and controller.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CL-008 | MUST | Run the default node agent without root privileges and supervise each server instance as an independently stoppable native child process. | Start two instances without a container runtime, crash one and verify continued sibling ticks and controller access. | 15, 20 |
| CL-009 | MUST | Enroll remote nodes explicitly and authenticate versioned control streams and local runtime registrations against their assigned identities. | Reject an unenrolled agent, a revoked identity, an incompatible protocol and a runtime claiming another assignment. | 15, 16, 59 |
| CL-010 | MUST | Report node generation, labels, architecture, physical and logical CPUs, allocatable memory, disk, I/O pressure, network capacity, cached releases and running assignments. | Reconnect a node after capacity and cache changes and compare inventory with the supervisor’s process list. | 15, 59 |
| CL-011 | MUST | Reserve ports, working directories and resource budgets before spawn and reclaim them on failed startup or confirmed exit. | Race starts for the last port and memory reservation, force an early exit and verify successful reuse without overlap. | 15 |
| CL-012 | MUST | Fetch only missing release artifacts into a local content-addressed cache and verify each digest before launching the instance. | Launch two replicas from one template, count downloads, corrupt a cached blob and check that no invalid executable runs. | 9, 15 |
| CL-013 | MUST | Allocate compute workers and enforce configured memory, CPU and process budgets using available host controls while exposing any unenforceable limit. | Inspect worker counts and Linux control groups under load and repeat on a host without limit delegation to verify explicit warnings. | 15, 30, 59 |
| CL-014 | MUST | Keep development and production identities, data roots, access rights and resource quotas separate on shared nodes. | Attempt cross-environment file reads, management calls and quota exhaustion from a development instance. | 12, 15, 28 |
| CL-015 | MUST | Advertise an instance to routing only after authenticated registration, endpoint reachability and an engine-ready report under [RT-009](runtime.md#instance-lifecycle) for the current generation. | Delay each prerequisite independently and observe zero available seats until the final readiness acknowledgement. | 16, 17 |
| CL-016 | MUST | Derive instance health from [RT-011](runtime.md#instance-lifecycle) reports and track drain, save and stop acknowledgements, timeouts and exit reasons by generation. | Run a player session through shutdown, simulate an unresponsive process and inspect recorded timeouts and exit status. | 15, 16 |
| CL-017 | MUST | Bound automatic restarts with backoff and quarantine repeated failures until recovery or an authorized retry. | Inject a crash loop under a virtual clock and verify the retry limit, recorded diagnosis and manual recovery. | 15, 16 |
| CL-018 | MUST | Reconcile surviving child processes after agent or controller restart before launching replacements. | Disconnect both services while players remain online and verify that reconciliation adopts the current generation exactly once. | 15, 16, 59 |

## Scaling and placement

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CL-019 | MUST | Give each group a single scaling authority with fixed, ready-buffer, counter-based and scheduled policies plus expiring manual overrides. | Combine conflicting owners, schedules and manual scaling and verify rejection or deterministic precedence and return to policy on expiry. | 14, 58, 97 |
| CL-020 | MUST | Compute a bounded replica target from occupied, reserved, queued and warm demand in the group’s capacity unit without double-counting a ticket. | Test rounding at a capacity boundary and transitions from queued to reserved to occupied for shared matches and exclusive rounds. | 52, 54, 58 |
| CL-021 | MUST | Count healthy replicas and unexpired startup assignments toward provisioning while keeping unfinished starts out of routable capacity. | Reconcile every 30 seconds during a simulated two-minute boot, then expire a stuck start and verify exactly one replacement. | 16, 58 |
| CL-022 | MUST | Scale an eligible group from zero on queued demand, hold the party in limbo and transfer it together once capacity is ready. | Start with no arenas, enqueue a party, delay readiness and check one allocation and preserved queue age. | 53, 54, 58 |
| CL-023 | MUST | Scale down only empty, unreserved replicas after a stabilization window, protecting active matches and checkpointing writable worlds before stopping. | Test a provisional five-minute idle window with a late reservation, an active round and an interrupted build save. | 58, 60 |
| CL-024 | SHOULD | Size warm capacity from measured arrival rates, p95 startup duration by template and node class, and a configurable burst allowance. | Replay calm, burst and slow-start traces and compare predicted spare seats, queue ages and idle time with a fixed buffer. | 58 |
| CL-025 | SHOULD | Keep a proxy with limbo and a lobby available by default while allowing idle game, build and development groups to reach zero. | Simulate an empty network and a scheduled tournament and inspect minimum counts and prewarming before the first join. | 20, 58 |
| CL-026 | MUST | Reject placements that exceed node or network budgets, including startup peaks, host headroom and overlap during a rollout. | Race two placements that fit independently and verify one reservation and a diagnostic naming the limiting resource. | 14, 59, 60 |
| CL-027 | MUST | Exclude stale, draining or incompatible nodes and enforce storage access, connectivity, world ownership, affinity and failure-domain constraints. | Remove an eligible node and verify a pending assignment with reasons when no legal placement remains. | 59 |
| CL-028 | SHOULD | Prefer consolidation and cached local data for disposable replicas while spreading redundant proxies and costly simulations across eligible hosts. | Replay a fixed node inventory with uneven pressure, cache hits and cost and inspect the winning placement and rejected alternatives. | 59 |
| CL-029 | SHOULD | Limit concurrent terrain generation, map meshing and pack builds to the background resource budget. | Saturate each job queue during a bot match and measure concurrency, foreground tick delay and eventual job completion. | 33, 59, 78 |
| CL-030 | MUST | Keep process scaling independent of host purchases and require explicit authorization and a configured spending ceiling for paid provisioning. | Exhaust local capacity with purchasing disabled, then reject a simulated purchase over the approved ceiling. | 58, 59 |
| CL-031 | SHOULD | On entry-node loss, throttle admissions before surviving proxies exceed their configured safety limits. | Remove a busy proxy during a join burst and measure remaining headroom, queued demand and continuity of established play. | 56, 59, 99 |

## Deployment and durable worlds

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CL-032 | MUST | Deploy a compatible canary and compare startup errors, tick duration, memory and disconnects against configured limits before continuing in bounded batches. | Inject a canary regression, check automatic halt and verify that the previous healthy revision remains available for rollback. | 60 |
| CL-033 | MUST | During rolling backend upgrades, maintain ready capacity, switch lobby occupants in bounded batches and let active matches finish on their original release. | Upgrade under continuous joins and verify uninterrupted client connections, zero admissions to drained replicas and no mid-match revision changes. | 18, 52, 60 |
| CL-034 | MUST | Enforce one active writer per persistent world by fencing old generations before restart, migration or failover. | Partition the owner, attempt takeover, resume the stale writer and verify that conflicting writes never commit. | 22, 59, 60 |
| CL-035 | MUST | Coordinate player and chunk writes with the runtime and publish a checkpoint manifest atomically only after all referenced data is durable and verified. | Interrupt each save phase and restore the newest complete checkpoint with consistent player and world state. | 16, 22, 60, 97 |
| CL-036 | MUST | Require a verified checkpoint and compatibility check before upgrading a persistent world and declare whether a migration allows rollback or requires restore. | Exercise compatible and irreversible schema changes, reject an incompatible start and recover using the declared path. | 60, 97 |
| CL-037 | COULD | Offer optional drivers for containers and for Agones on Kubernetes through the same group, allocation and counter operations. | Run lifecycle conformance tests against each enabled driver and reject competing replica controllers. | 97 |

## Recovery, secrets and operator visibility

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CL-038 | MUST | Store encrypted service secrets separately from templates and artifacts, scope access by service and environment and support rotation of credentials and agent identities. | Rotate a synthetic credential, deny old and cross-environment access and inspect plans, events, logs and exported templates for disclosure. | 12, 97 |
| CL-039 | MUST | Create encrypted local backups of metadata, audit history, referenced artifacts and world checkpoints with integrity checks and separately held recovery material. | Restore a complete network in an isolated directory and reject a damaged archive, missing blob and absent recovery key. | 97 |
| CL-040 | MUST | Enforce configurable hourly, daily and weekly backup retention and storage limits without deleting data referenced by surviving generations. | Simulate retention rollover and a full disk, then verify every retained manifest and report unsatisfied backup policy. | 97 |
| CL-041 | MUST | Automate clean-machine restore drills against a published small-installation dataset with provisional recovery point and recovery time limits of 15 and 30 minutes respectively. | Destroy the test installation, restore on a fresh machine, verify a playable world and measure lost write history and elapsed recovery time. | 97, 99 |
| CL-042 | COULD | Replicate encrypted backup generations to an optional S3-compatible destination. | Interrupt replication, resume it and restore a verified generation with local copies unavailable. | 97 |
| CL-043 | MUST | Provide built-in views of resource pressure, tick and startup percentiles, capacity by state, queues, failed allocations, deployment status, idle capacity and estimated cost. | Compare a Studio overview and per-group views with injected workload counters on a machine without an external monitoring stack. | 16, 19, 58, 71 |
| CL-044 | MUST | Keep bounded structured logs and time-bucketed metrics correlated by operation, deployment and instance generation. | Flood logs, disconnect a viewer and verify retention bounds, visible gaps and a traceable crash-to-restart history. | 9, 15, 71 |
| CL-045 | MUST | Expose group scaling, instance controls, live console, log streaming and a workspace-restricted file browser in Studio. | Run an allowed command, revoke access during streaming and reject traversal, symlink escape and out-of-scope writes. | 12, 71 |
| CL-046 | COULD | Allow Prometheus-compatible metrics or OpenTelemetry export without coupling service health to the collector. | Disable the collector under load and verify bounded queues and continued local diagnostics. | 97 |

## Acceptance and affordability

The single-machine demonstration and the larger planning exercise answer different questions. The first measures what fits on a small host. The second tests whether comparable capacity would cost less at scale. All limits and cost inputs below are provisional until benchmarked or priced for a specific deployment.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| CL-047 | SHOULD | Keep combined idle resident memory for control, node, proxy and management services below a provisional 256 MiB with no active game worlds. | Benchmark after five idle minutes and publish process boundaries, sampling window, resident memory and hardware. | 20, 30, 99 |
| CL-048 | SHOULD | Make a cached development template joinable within a provisional 10 seconds on reference hardware and expire unused development sessions automatically. | Measure request-to-bot-join time over repeated warm starts and verify release of all reserved resources after inactivity. | 28, 58, 99 |
| CL-049 | SHOULD | Target a provisional fleet average of one CPU scheduling unit and 3 GiB per game process with sustained p95 tick duration below 50 ms at the declared supported load. | Replay representative maps, entity counts, view distances, packs and player actions and report per-distro results alongside fleet averages. | 30, 99 |
| CL-050 | MUST | Demonstrate a playable network on one small VPS under repeatable bot load and publish its sustainable concurrency at declared latency, memory and recovery limits. | Run the single-host fixture below, report failed targets and identify the first bottleneck as load rises. | 20, 99 |
| CL-051 | MUST | Publish a reproducible cost comparison separating measured utilization, provisioned capacity and modeled spending with explicit hardware, price dates, exclusions and sensitivity to load. | Recompute the fixture below, compare like-for-like Java workloads on Atoll, Pumpkin and a prior server stack, and explain differences in functionality or traffic. | 3, 99 |

### CL-050 single-host fixture

Use the **provisional** targets in [raphael-goetz/atoll/docs/vision.md](../vision.md) for a Linux VPS with at most 4 virtual CPUs, 8 GiB RAM and €20 in recurring monthly charges. Include required storage, traffic and add-ons. State tax, region, discounts and backup assumptions.

1. Configure ten groups with scale-to-zero for idle games. Run the proxy, lobby parkour, both reference games, pack hosting, Kraken, moderation and Studio on the host. Generate load elsewhere.
2. Repeat three 30-minute runs with 100 bots, starting with 50 in the lobby, 24 in each of two arena processes and two queued. Exercise parties, packs, chat, combat, switches, reconnects, settlement and a map rollout and rollback. Check for zero double admissions, lost committed results or unexpected disconnects.
3. Measure fallback and replacement after a replica failure separately from steady play. Increase load to saturation and publish per-run tick, CPU, peak memory, queue and recovery results, input fixtures, monthly cost and cost per connected player-hour.

### CL-051 planning fixture

Use these **provisional scenario inputs** for 35 game processes and three independent entry hosts. The anonymized game and entry reservations are summarized in [raphael-goetz/atoll/docs/vision.md](../vision.md). Historical invoices and measured utilization were not found. The remaining figures are assumptions for testing the calculation.

| Workload | Comparison CPU units | Comparison GiB | Atoll CPU units | Atoll GiB |
|---|---:|---:|---:|---:|
| Game processes | 77 | 402 | 35 | 105 |
| Entry points including waiting rooms | 12.75 | 48.75 | 6 | 12 |
| Shared services, storage coordination and monitoring | 70 | 248 | 7 | 16 |
| Total | 159.75 | 698.75 | 48 | 133 |

Use the host count `max(3, ceil(CPU units / 24), ceil(GiB / 150))`. At an assumed €371.13 per host plus €6.66 per network per month for remote storage, seven hosts cost €2,604.57 and three cost €1,120.05, a modeled reduction of about 57%. Doubling the Atoll game budget to two units and 6 GiB per process raises the estimate to four hosts and €1,491.18. Adding 60 CPU units and 216 GiB for separate data services to the original Atoll scenario instead gives five hosts and €1,862.31. Recheck placement constraints and failure headroom separately.

The fixture assumes local storage and traffic are included. It excludes labor, setup, domains, paid support and extra traffic protection. Stopping a replica releases capacity. Only a price or billing change reduces a fixed monthly host charge.
