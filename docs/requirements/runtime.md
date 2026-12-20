# Runtime and server profiles

The Steps column refers to `raphael-goetz/atoll/docs/ROADMAP.md`. The engine boundary and build ownership follow `raphael-goetz/atoll/docs/architecture/crate-map.md`. A distro is a server build with a declared set of capabilities and a runtime profile that selects which of them to use.

## Engine pin and integration

The starting profile is Java Edition 26.4.1, protocol 779, world data version 5141 and resource-pack format 104.0. See `Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/game_version.rs`. The embedding reference is `Pumpkin-MC/Pumpkin/tools/pumpkin-headless-client-bot/src/bot_tests/embedded_stop.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| RT-001 | MUST | Keep Pumpkin as an excluded, pinned, squashed subtree with path dependencies and record each single-purpose patch in `vendor/PATCHES.md`. | Review the upstream revision, subtree diff, workspace membership and patch log together. | 7 |
| RT-002 | MUST | Restrict direct dependencies on Pumpkin internals to `atoll-pumpkin` for engine operations and `atoll-wire` for the shared Java protocol. | Check the Cargo dependency graph and public API signatures, allowing the separate permissive plugin SDK exception from the crate map. | 5, 7 |
| RT-003 | MUST | Publish the immutable Pumpkin revision, latest Java release supported by that pin, protocol, world data, pack format and Atoll content schema as one compatibility record per release. | Compare release metadata with generated constants and load matching and mismatched fixtures for each field. | 7, 8, 31, 98 |
| RT-004 | MUST | Boot `atoll-server` from `atoll.toml` into a void world through the adapter and accept the pinned Java client. | Run an `atoll-testkit` bot through login, play, chat and movement and reject a mismatched protocol with a version diagnostic. | 8, 11 |
| RT-005 | MUST | Gate every pin change on replaying the patch series and passing the compatibility suite for each supported distro. | Review upgrade results for login, saves, item components, entity metadata, packs and performance against the previous pin. | 7, 30, 50 |
| RT-006 | SHOULD | Build from locked dependencies and verified cached vanilla inputs without downloading during compilation. | Run clean and incremental builds offline, record both durations and reject a corrupted input. | 6, 7, 30 |

## Instance lifecycle

Pumpkin exposes embedded construction and accepts host-supplied connections in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/lib.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/pending.rs`. [Cloud](cloud.md) owns placement and process supervision. [Network](network.md) owns identity forwarding and admission.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| RT-007 | MUST | Give each embedded instance independent configuration, data directories, connection intake, tick startup and shutdown results. | Run two instances in one host with distinct worlds and verify that player data, settings and failures stay local. | 8, 21 |
| RT-008 | MUST | Accept an in-memory Java connection and drain and stop its instance without terminating the host or interrupting a sibling instance. | Join over a duplex transport, request stop twice and check a control operation and continuing sibling ticks. | 8, 16, 21 |
| RT-009 | MUST | Report preparing, ready, serving, draining, stopped and failed states to the node, withholding readiness until world, content and initial tick checks pass. | Inject each startup failure and assert that the instance never advertises readiness. | 16, 21 |
| RT-010 | MUST | Reject new sessions on drain, allow existing sessions to leave within the configured grace period and report the final save or discard outcome. | Race a join against drain, expire the deadline with a connected bot and inject a failed save. | 16, 21, 22 |
| RT-011 | MUST | Register the instance with its node and report its identity, generation, capabilities, effective release, player count, ticks per second and memory. | Restart the instance and compare both generations of status reports with the running server. | 16, 23 |
| RT-012 | MUST | Apply explicit node-assigned limits to simulation, compute, generation and chunk I/O workers, including shared pools. | Start several replicas on one host and count active workers under simultaneous chunk loads against the assigned limits. | 15, 21, 30 |

## Tick, policy and content hooks

Review event dispatch and scheduling together in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/plugin/mod.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/world/entity_islands.rs`. The latter uses listener registration when deciding whether entities can run in parallel. [Content](content.md) specifies the gameplay results of the hooks below.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| RT-013 | MUST | Drain a bounded queue of typed host commands before simulation in a defined order with explicit overload and completion results. | Flood a paused ticker, resume it and compare accepted command order, rejection counts and completion ticks with the trace. | 21 |
| RT-014 | MUST | Run cancellable handlers in declared priority order with deterministic ties and expose the final outcome to read-only observers. | Shuffle registrations, cancel midway and check identical decisions and immutable observer snapshots on replay. | 21 |
| RT-015 | MUST | Enforce local policy after mutable handlers and before committing admission, chat, commands or protected inventory actions. | Register an extension that tries to reverse a denial in each path and verify zero forbidden effects. | 21, 35, 82, 83 |
| RT-016 | MUST | Keep remote calls, compilation and blocking observer work outside simulation callbacks and bound their pending queues. | Stall storage, control and an observer independently and check continued ticks with bounded queues and reported overload. | 21, 30, 50 |
| RT-017 | MUST | Install a validated snapshot at a tick boundary only if its expected revision and required capabilities still match. | Race two revisions during active play, check one complete snapshot per tick and restore the prior working snapshot after a failed activation. | 21, 50, 63 |
| RT-018 | MUST | Return the applied revision, tick and effective settings for live changes and flag incompatible listener, storage, registry or feature changes as restart-required. | Change a live simulation setting and compare active chunks with reported values, then request a storage format change and check unchanged running state. | 21, 23, 63 |
| RT-019 | MUST | Expose typed hooks that validate the complete item stack before inventory writes and update custom block data only when the corresponding block mutation commits. | Exercise creative slot input and failed block writes through the adapter and inspect the complete component patch and commit result. | 35, 36, 37 |
| RT-020 | MUST | Distinguish persistent displays from transient actor children and expose viewer pairing, interaction and removal callbacks through the adapter. | Reload an item display with its stack, reconstruct a transient child once and trace callbacks as a viewer enters and leaves. | 38, 43, 45 |
| RT-021 | MUST | Surface the pack UUID and response for each connection during both configuration and play before advancing any content gate. | Replay both packet paths against the same status matrix and check that the host can withhold activation. | 34 |
| RT-022 | SHOULD | Use typed events and direct counters for standard content, policy and metrics so these features preserve eligible parallel entity scheduling. | Compare scheduler decisions and listener inventories with the features on and off in a disjoint-entity fixture. | 21, 30, 50 |

## World storage and reset

Opening a world can trigger region conversion and source deletion in `Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/level.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/chunk/io/converter.rs`. [Maps](maps.md) defines import, publication and editing policy.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| RT-023 | MUST | Select a read-only, copy-on-write or writable storage provider before opening any region, entity or player data. | Record file operations from construction through shutdown for every provider, including manual save and unload. | 22 |
| RT-024 | MUST | Preserve every byte of published snapshots across startup, gameplay, checkpoint, unload and shutdown, with implicit conversion and source deletion disabled. | Hash the complete file tree before and after each stage, including incompatible-format and failed-start cases. | 22, 29 |
| RT-025 | MUST | Define missing-chunk behavior per profile and reject generation requests where generation is disabled. | Visit a missing boundary chunk and verify the configured empty result or error with no generator tasks or base writes. | 22, 23 |
| RT-026 | MUST | Isolate changes in per-instance overlays and discard all changed chunks, entities and pending work when resetting an instance to its immutable base. | Edit the same coordinates in two instances, reset one and compare both instances and the base after late writes arrive. | 25, 29 |
| RT-027 | MUST | Return a small map to joinable base state in under one second under the published reset scenario (provisional target). | Benchmark from reset request to readiness with a documented map digest, changed-chunk count and hardware, then verify the restored state. | 29, 30 |
| RT-028 | MUST | For writable worlds, coordinate player and chunk flushes and return a failed checkpoint if any required write fails. | Interrupt each flush stage and verify recovery from the last complete checkpoint with no false success. | 22, 26, 27, 97 |

## Distro capabilities

The profiles below build on the engine settings in `Pumpkin-MC/Pumpkin/crates/pumpkin-config/src/world.rs` and the simulation paths in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/world/mod.rs`. [Gameplay](gameplay.md) covers component execution and match state. [Network](network.md) defines waiting-room behavior in NW-030.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| RT-029 | MUST | Support `atoll-server --distro <name>` and publish a capability matrix distinguishing compiled features from enabled runtime policies for every profile. | Build each specialized artifact independently with explicit Cargo features and compare its reported capabilities with the matrix and all-in-one build. | 23 |
| RT-030 | MUST | Compile out unused implementations, registrations, initialization and exclusive dependencies for generation, AI, spawning, redstone, environmental physics, lighting, saving and plugin loaders in specialized builds. | Inspect each feature graph and startup trace, then exercise retained player collision and projectile behavior with environmental updates disabled. | 23, 30 |
| RT-031 | MUST | Reject a manifest requiring unavailable subsystems before accepting players and name the missing capabilities. | Request a generation worker and mob goal on a stripped lobby and check the rejection and zero admissions. | 23, 24 |
| RT-032 | MUST | Run the lobby on a read-only map with displays and interactions enabled and mob AI, natural spawning, redstone and world generation disabled. | Join bots, interact with a display and verify zero work counters for each disabled subsystem. | 24 |
| RT-033 | MUST | Run multiple arena matches in one process from immutable templates with independent overlays and no durable world or player saves. | Run two simultaneous rounds, reset either one during combat and inspect disk writes and the other round’s state. | 25, 29 |
| RT-034 | MUST | Provide creative build sessions with writable worlds, builder permissions and independently switchable physics policies. | Save and reopen a build, deny an unauthorized edit and vary physics in one session while another continues unchanged. | 26 |
| RT-035 | MUST | Enable generation, supported vanilla simulation and persistent player and world data in survival and document known parity gaps for the pin. | Test terrain expansion, mob behavior, block updates and inventory recovery after restart against the published capability list. | 27 |
| RT-036 | MUST | Provide development-only debug overlays, profiling access and hot reload of compatible content and game revisions. | Reload a development session, reject an invalid update and verify that ordinary production sessions cannot access debugging controls. | 28, 50, 91 |
| RT-037 | MUST | Run waiting-room limbo through the proxy and Java wire facade without constructing a Pumpkin world or starting a simulation worker. | Inspect allocations and worker traces while queued bots receive keep-alives and position updates. | 18, 53 |
| RT-038 | MUST | Disable native extension loading by default and keep untrusted game components on the capability-limited game host. | Place a native test library in the default plugin directory and verify it never loads under any default profile. | 23, 91 |
| RT-039 | COULD | Allow validated baked lighting on static maps to replace dynamic lighting work. | Compare client light data with reference chunks and reject missing or incompatible baked data. | 23, 24 |

## Measurements and provisional budgets

The benchmark covers the full tick, including its final callbacks. See `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/server/ticker.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/chunk_sender.rs` for timing and chunk delivery. [Cloud](cloud.md) separately covers fleet sizing and monthly cost.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| RT-040 | MUST | Record total and per-phase tick work, scheduling delay, missed deadlines, content time, RSS, CPU time, chunk activity, entity counts and outbound queue depth. | Inject a slow final callback and a slow reader and check that timing and queue metrics reflect both effects. | 9, 16, 21, 30 |
| RT-041 | MUST | Run repeated 30-minute bot scenarios for the profiles below on documented hardware with cold and warm starts and clustered and dispersed players. | Review scenario manifests, seeds, startup times, peak RSS, CPU seconds, allocation rate, outbound throughput and p50, p95 and p99 tick work where applicable. | 30, 99 |
| RT-042 | MUST | Publish reproducible results and run a nightly regression gate against versioned baselines, comparing game distros with the same unmodified Pumpkin pin on identical hardware. | Rerun a published workload and inject a regression above the recorded tolerance to verify that the gate fails. | 30, 99 |
| RT-043 | SHOULD | Sustain 20 TPS with p95 tick work below 40 ms and p99 below 50 ms for each game-server workload below (provisional targets). | Benchmark full ticks including end callbacks and report each profile’s percentiles and achieved TPS separately. | 30, 99 |
| RT-044 | SHOULD | Stay within the provisional upper bounds for peak process RSS and average logical cores in the reference workloads below. | Compare direct process measurements with each ceiling and publish separate stress runs for join bursts, resets, generation, mass edits, animated scenes and slow clients. | 30, 50, 99 |

### RT-041 and RT-044 reference workloads

All ranges are **provisional** sizing estimates for a single optimized Java-only instance on Linux with bounded workers and warm local storage. Lower endpoints are estimates, never required minimum consumption. One logical core means one CPU-second per elapsed second. Measure proxy and limbo separately. View and simulation distances are in chunks.

| Profile | Workload | RSS (MiB) | Average logical cores |
|---|---|---:|---:|
| Proxy | 250 sessions with authentication, forwarding and routing | 80–220 | 0.15–0.7 |
| Limbo | 150 waiting players with a fixed scene, UI and keep-alives | 60–180 | 0.05–0.3 |
| Lobby | 50 players, view 6, simulation 3, displays and interactions | 200–550 | 0.3–1.0 |
| Arena | 24 players, view 6, simulation 4, combat and temporary edits | 250–700 | 0.5–1.5 |
| Build | 8 builders, view 10, tools, lighting and saving | 450–1,200 | 0.4–2.0 |
| Survival | 20 players, view 8, simulation 6, generation and persistence | 900–2,500 | 1.2–4.0 |
| Development | 5 developers with full simulation and diagnostics | 600–1,800 | 0.4–2.5 |
