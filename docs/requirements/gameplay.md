# Game host, Rust SDK and test harness

A definition describes the rules. A component implements decisions. A match runs one pinned release with a roster and a seed. A result records the outcome and its settlement.

The Steps column cites `raphael-goetz/atoll/docs/ROADMAP.md`. `raphael-goetz/atoll/docs/architecture/crate-map.md` assigns native execution to `atoll-game-host`, the guest library to `atoll-game-sdk` and testing to `atoll-testkit`. [Routing](network.md) owns seat allocation, [runtime](runtime.md) owns world overlays and [Kraken](cms.md) owns publication.

## Execution and isolation

Pumpkin integration examples include permission and memory controls in `Pumpkin-MC/Pumpkin/crates/pumpkin-wasm-host/src/runtime.rs` and execution metering in `Pumpkin-MC/Pumpkin/crates/pumpkin-wasm-host/src/worldgen_worker.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| GM-001 | MUST | Run each match as an independent Wasmtime component instance with its own roster, state, timers, event queue, seed and world lease. | Run two simultaneous matches of the same game and mutate one match’s blocks, timers, scores, teams and phase while comparing the other with a control. | 25, 91 |
| GM-002 | MUST | Link only the versioned Atoll WIT interfaces permitted by the host, release and distro, with ambient filesystem, environment and network access disabled. | Load guests requesting incompatible imports, an unsupported version and unauthorized capabilities and confirm all fail before play. | 23, 91 |
| GM-003 | MUST | Enforce per-match memory, execution time, fuel, host-call and output limits, isolating traps and overruns to the offending match. | Loop, grow memory, flood effects and trap in separate guest fixtures while a second match finishes normally. | 91 |
| GM-004 | MUST | Supply immutable inputs and accept only bounded typed effects validated by the host against current ownership, generation, permissions and game rules. | Attempt a cross-match teleport, excess reward and stale entity mutation and inspect rejected effects and unchanged state. | 21, 91 |
| GM-005 | MUST | Decide cancellable damage, building, item use and inventory actions synchronously within a declared budget and apply a documented safe fallback on timeout. | Stall each decision handler and verify the host resolves the action once and preserves protected state. | 21, 91 |
| GM-006 | MUST | Dispatch completed actions, joins, eliminations, scores and timers in ordered per-match batches without blocking on external I/O. | Capture repeated runs with the same input order and delayed persistence and compare event sequences and tick traces. | 91 |
| GM-007 | MUST | Pin the component, game definition, map, kit, translation, model and pack revisions before admitting a match. | Replace every dependency during play and verify reconnects and late spectators still see the original release. | 63, 66, 91 |
| GM-008 | MUST | Stage and validate a replacement component for new matches while existing matches drain on their pinned release. | Hot reload valid and invalid builds under load and verify that failed activation keeps the previous build joinable. | 28, 91 |
| GM-009 | COULD | Migrate live state only at a declared safe phase boundary using a compatible versioned transform with automatic recovery on failure. | Reject a malformed transform and compare the resumed match with an unmigrated control. | 91 |

## Lifecycle and developer contract

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| GM-010 | MUST | Provide permissive Rust bindings and macros for typed events, commands, settings, phases, references and effects targeting `wasm32-wasip2` without Pumpkin dependencies. | Build a standalone guest using only the published SDK, inspect its dependency graph and load it in the host. | 5, 91, 92 |
| GM-011 | MUST | Generate typed settings and references from the game schema and allow compatible definition changes without recompiling the guest. | Change a timer, kit and localized view in Kraken and start a match with the original component digest. | 66, 92 |
| GM-012 | MUST | Reject unreachable phases, invalid player bounds, impossible team sizes, missing spawns, invalid loot weights and incompatible dependencies before game publication. | Validate one broken fixture per rule and inspect the failing fields and reference chain. | 66, 77, 92 |
| GM-013 | MUST | Evaluate transition guards before ordered phase exit, cleanup and entry, supporting advance, explicit switch, restart, finish and abort. | Trace accepted, cancelled and reentrant transitions and check that each callback runs once in order. | 91, 92 |
| GM-014 | MUST | Scope listeners, timers, subscriptions, entities, views and world leases to their match, phase or player session and release them on every exit path. | Repeatedly finish, abort, disconnect and trap, checking for zero remaining owned resources and no callbacks into the next generation. | 91, 92 |
| GM-015 | MUST | Schedule callbacks by integer due tick and stable insertion order with pause, resume, reset, cancellation and scoped cooldowns. | Advance a virtual clock across equal deadlines, paused countdowns and phase exits and compare the exact callback sequence. | 92 |
| GM-016 | MUST | Expose readiness, arrival, completion and release through generation-checked match leases while leaving process shutdown and replica management to the host. | Replay late lease events after reassignment and confirm that terminating one match leaves sibling matches running. | 54, 91, 92 |
| GM-017 | SHOULD | Use the same game API for local and multi-node matches and keep broker, deployment and database clients out of the guest. | Run one unchanged component in both topologies and compare its observed lifecycle and settlement. | 59, 92, 93 |

## Standard library

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| GM-018 | MUST | Support joins, eliminations, spectator restrictions, late-arrival policy and bounded reconnect windows using authenticated roster membership. | Exercise a countdown disconnect, expiry, duplicate return and spectator attempts to affect combat, items and scoring. | 52, 92 |
| GM-019 | MUST | Support manual team selection and seeded automatic balancing with capacity, friendly-fire policy and indivisible parties when requested. | Test tied occupancy, oversize groups, feasible non-greedy assignment and impossible rosters with explicit overflow results. | 54, 92 |
| GM-020 | SHOULD | Select a compatible released map variant by roster size, team layout, available spawns and required capabilities. | Supply small, large and incompatible variants and verify deterministic selection or a diagnostic when none fits. | 77, 92 |
| GM-021 | MUST | Resolve saved kit layouts by permanent entry IDs, repairing collisions with defaults and free slots and rejecting equipment that cannot fit. | Reorder, add and remove entries with conflicting preferences and compare equipped quantities and identifiers with the shared kit. | 66, 92 |
| GM-022 | MUST | Provide typed objectives, progress events, rounds, win conditions, timeouts, draws and abort outcomes without requiring a winner. | Exercise simultaneous elimination, tied scores, an empty roster and a completed multi-round objective. | 92, 93 |
| GM-023 | MUST | Provide localized messages, titles, action bars, boss bars, sidebars, menus, NPCs and holograms as scoped viewer-specific handles. | Show different locales and team views to two clients and verify cleanup on exit. | 39, 40, 49, 65, 92 |
| GM-024 | MUST | Update only changed rows, slots and bindings and avoid duplicate presentation packets for unchanged views. | Change one statistic among many players, count affected packets and verify zero further sends for identical rendered values. | 92 |
| GM-025 | MUST | Bind actions to a server-owned view revision and action ID independent of displayed names, translated lore and client-supplied values. | Replay a stale menu click and alter a displayed price while verifying no item or balance change. | 40, 92 |
| GM-026 | SHOULD | Index interactive placements by world instance and nearby cells and instantiate them only while relevant to players. | Benchmark one local interaction before and after adding thousands of distant placements and compare candidate and loaded-chunk counts. | 76, 92 |
| GM-027 | COULD | Offer reusable trigger, movement, loot and cosmetic primitives with per-viewer visibility and explicit ownership checks. | Build a checkpoint course with a movement pad, loot trigger and private effect and test access with two bots. | 92, 93 |

## Durable progress and results

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| GM-028 | MUST | Separate ephemeral match state, versioned profiles, statistics and ledger operations behind typed APIs with bounded asynchronous persistence. | Delay writes, fill the queue and verify explicit backpressure without a blocked tick or a false receipt. | 9, 91, 92 |
| GM-029 | SHOULD | Subscribe only to profiles in local use and evict inactive profiles under a configured cache limit. | Rotate players across many matches and compare active subscriptions, cache size and reads after eviction. | 92 |
| GM-030 | MUST | Enforce account-wide quotas and cooldowns with durable atomic claims, explicit expiry and conditional refunds. | Race claims from two instances, restart and retry the same refund before advancing the clock. | 9, 92 |
| GM-031 | MUST | Validate match ownership, roster and reward authority and commit one immutable result, statistics update, ledger entries, grants and receipt together. | Retry finalization across a crash, submit a conflicting winner and check for one result and one reward per eligible operation. | 9, 92, 93 |
| GM-032 | MUST | Settle in-game purchases as an atomic debit, entitlement grant and receipt with duplicate protection and no negative balances. | Race purchases against the last available balance, interrupt fulfillment and verify inventory and ledger consistency on retry. | 9, 92 |
| GM-033 | SHOULD | Provide indexed rankings by game, season and statistic with deterministic ties and clearly identified provisional match standings. | Compare tied and late results across a season change with a reference ranking before and after settlement. | 92 |

## Verification, examples and scaffolding

Pumpkin supplies native test support in `Pumpkin-MC/Pumpkin/crates/pumpkin-gametest/src/lib.rs`. The pinned host reports unimplemented guest test calls in `Pumpkin-MC/Pumpkin/crates/pumpkin-wasm-host/src/gametest.rs`. Test each integration by running it.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| GM-034 | MUST | Run compiled components in deterministic simulation with virtual ticks, seeded randomness, synthetic players, mock world queries and isolated settlement. | Advance thousands of ticks without sleeping and compare repeated outcomes, effects and cleanup counters. | 11, 91, 92 |
| GM-035 | MUST | Record ordered inputs, release pins, seed, authoritative world responses and asynchronous outcomes sufficient to replay component decisions. | Replay a match after a code upgrade using its pinned component and identify the first divergent tick in a deliberately altered trace. | 91, 93 |
| GM-036 | MUST | Exercise movement, damage, inventories, interactions, spawning and cleanup in isolated worlds through the real Pumpkin adapter and simulated players. | Run native engine integration fixtures and fail the suite on an unsupported or skipped required host call. | 11, 91, 93 |
| GM-037 | MUST | Run headless Java bots through normal proxy login, pack negotiation, routing, menus, combat, reconnect and scoreboard updates. | Compare client-observed play with the authoritative result and verify no remaining reservation or world lease. | 11, 20, 93 |
| GM-038 | MUST | Ship two distinct reference minigames and a lobby parkour built solely with the SDK and Kraken definitions. | Build all three without internal dependencies and complete each with bots, including a two-versus-two duel with kits and rewards. | 66, 93 |
| GM-039 | MUST | Include a complete bot-played scenario, a failure path and a replay assertion with every template. | Generate every template, run its tests and confirm that a broken objective or leaked timer fails the suite. | 93, 94 |
| GM-040 | SHOULD | Report per-match p50, p95 and p99 tick duration, resident memory, guest execution time, storage latency, network traffic and live resource counts under fixed bot workloads. | Benchmark increasing concurrent matches with the same map, seed and player actions and report shared process costs separately. | 30, 93, 99 |
| GM-041 | MUST | Scaffold a Rust game from a template through Studio, CLI, REST or MCP and generate bindings, assets, tests and a pinned development build. | Supply identical inputs through all four surfaces and compare generated manifests and validation results. | 94, 95 |
| GM-042 | MUST | Let creators edit phases, teams, kits, rewards, map markers and objectives, then inspect field-linked build failures and a playtest timeline in Studio. | Break a spawn reference, navigate to the failing field, repair it and inspect transitions and effects from a new test. | 69, 79, 94 |
| GM-043 | MUST | Support private preview with bots, verified development deployment, publication, inspection and rollback of a complete game on the default single-machine installation. | From a fresh install, finish a preview, publish, play, restart, restore and verify that progress survives and preview rewards remain isolated. | 20, 93, 94, 98 |
