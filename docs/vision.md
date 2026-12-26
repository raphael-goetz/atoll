# Atoll’s vision

**Make Minecraft servers and networks affordable again.**

Atoll is a free, Rust-only game maker for Minecraft Java Edition. A small team should be able to run a lobby and several games on one inexpensive machine. When it fills up, they should know what ran out and what another node would buy them.

## Why a good network can close

A well-loved community network closed because hosting became too expensive. Bills can stay high between busy evenings. Each Paper server running in its own Java Virtual Machine (JVM) needs room for its heap and other memory. Spare servers multiply that cost across game modes. Kubernetes must fit those reservations even when servers sit empty.

The [Atoll cloud study](#evidence) compared **resource requests** for a previous network. The first two rows show the same ten groups, first as configured and then sized by autoscaling policy. Count only one of those rows.

| What the scheduler has to fit | CPU units | Memory |
|---|---:|---:|
| 28 explicitly configured game replicas | 58.5 | 322 GiB |
| 35 game replicas at the estimated autoscaling minimum | 77 | 402 GiB |
| Three proxies with waiting rooms | 12.75 | 48.75 GiB |
| Two replicated databases and a search cluster | 48 | 192 GiB |

The estimated minimum uses declared capacity per replica. It brings the total to **642.75 GiB** before messaging, monitoring and cluster overhead. Live player counts, measured usage and invoices were **not found**. This network ran its data services in the cluster. Choosing managed databases or search would add separate service charges.

Atoll aims to cut those costs by removing unused simulation, sharing processes across matches and embedding storage. Stopping an empty process frees capacity. The bill drops when the team can rent a smaller machine or give one up.

## Who Atoll is for

| Person or client | A task they can finish |
|---|---|
| Solo creator | Run `atoll up`, make an item and see it in game with its automatically served pack. |
| Small network team | Diagnose a growing queue, price extra capacity and upgrade servers while current matches finish. |
| Builder | Check spawns in a browser, share a revision and restore a previous map for the next match. |
| Moderator | Claim a case, inspect delivered messages, record a decision and answer a private support request. |
| AI agent | Use delegated access to draft a change, run bots and submit the change and results for review. |

## One game maker, nine parts

The [roadmap](ROADMAP.md) gives acceptance checks for each step. The [glossary](glossary.md) explains the terms.

| Pillar | What Atoll provides | Steps |
|---|---|---|
| 1. Server runtime | Extend Pumpkin through world, tick and event hooks. The game host runs each match in an isolated WebAssembly component built with the Rust SDK. | 7–8, 21–22, 91–94 |
| 2. Content | Build and host packs automatically for custom items, blocks, furniture, animated Blockbench mobs, sounds, fonts, menus, heads-up displays and cinematics. | 31–50 |
| 3. Distros | Choose a specialized lobby, arena, build, survival or development server. Proxy limbo holds queued players without a game world. | 18, 23–30 |
| 4. Network manager | Run proxies and servers, route parties, reserve seats, manage queues and scale replicas across nodes as demand changes. | 14–18, 51–60 |
| 5. Kraken CMS | Version content and configuration, review changes, publish to an environment and track activation across servers in real time. | 61–70 |
| 6. Building and maps | Make reversible edits in game, explore a 3D map without joining, compare snapshots and release a reviewed map to server groups. | 75–80 |
| 7. Moderation and live support | Handle reports, evidence, sanctions, appeals and private conversations across server switches. | 81–90 |
| 8. AI and automation | Expose the same operations through an API, command line and Model Context Protocol (MCP) server. Studio’s optional assistant, Tern, can use them too. | 10–13, 70, 94–96 |
| 9. Atoll Studio | Bring live operations, editors, previews and staff tools into one Dioxus web app, with a [shared design guide](style-guide/README.md). | 2, 19, 69, 71–74, 79, 86 |

## Principles we can test

1. **One machine first.** Start `atoll up` with a [single executable](requirements/platform.md#one-installation-and-a-free-default) and a writable directory. A bot must join the supervised lobby through the proxy and appear in Studio and MCP.
2. **Free by default.** On existing hardware, the local setup must cost €0 in additional licensing, hosting and subscriptions. Test it without a separate database, search service, broker, container daemon or AI provider. Hardware, electricity, connectivity, rented capacity and off-site backups still have costs.
3. **Every management action is an operation.** Define inputs, permissions, risk and results once. Studio, API, CLI and MCP must reject the same unauthorized change. Preview consequential changes and record the outcome.
4. **Releases are immutable.** Pin the runtime, distro, configuration, content, pack and map revisions. A running match keeps its pins. Rollback selects a previous compatible release in a new deployment, preserving history and player progress.
5. **Rust only.** Write the runtime, proxy, services, tools, games and browser app in Rust. Compile Studio to WebAssembly. Isolate engine dependencies in the [designated adapters](architecture/crate-map.md#rules).
6. **AI is a first-class, accountable client.** Limit agents to delegated capabilities. Record the requester, agent, change, approval and outcome. Reject stale plans and self-approval. Require [human confirmation](requirements/ai.md#planning-approval-and-execution) for production deployments, destructive actions, permission changes, sanctions and outbound support replies.
7. **Protect active play.** Refuse allocations on an unready or draining server. Race two requests for the last seat and admit exactly one. Verify that resetting an arena leaves the source snapshot unchanged.

## Non-goals for v0.1

- **Universal compatibility.** Target the latest Java Edition release supported by the Pumpkin pin. Exclude Bedrock bridging, drop-in JVM plugins and a guarantee of full vanilla parity.
- **A general hosting service.** Teams run their own networks. Kubernetes, Agones and external storage are optional. One machine carries no high-availability guarantee.
- **Mandatory mods or AI.** The reference games must work with a standard Java client and their packs. Authors must be able to work with AI disabled.

## What would count as success at v0.1?

[Step 99](ROADMAP.md) requires a representative network on one small virtual private server (VPS) under bot load and a published cost comparison. All targets are **provisional until benchmarked**. [Benchmarks](architecture/benchmarks.md#results) and the [cost report](architecture/costs.md) say which ones have been measured so far, met or missed.

| Test | Provisional target | Measurement boundary |
|---|---|---|
| Monthly hosting | One Linux VPS with at most 4 virtual CPUs and 8 GiB RAM for **€20/month or less** | Include recurring compute, storage, traffic and any required add-ons. Disclose tax, region, backup costs and discounts. |
| Idle platform | **Under 256 MiB** combined resident memory | Measure the controller, node agent, proxy and management services after five idle minutes, excluding game processes. |
| Active play | **20 ticks per second** with tick work **p95 under 40 ms** and **p99 under 50 ms** | Measure each game process separately. Include stalls and report scheduling delay, peak memory and CPU time. |
| Arena reuse | **Under 1 second** to reset a small map | Time from releasing the empty arena to readiness for the next match. Publish the fixture and verify its original digest. |
| Live enforcement | **p99 under 1 second** | Time from a [committed ban](requirements/moderation.md#sanctions-and-enforcement) to disconnection of the affected sessions on all healthy proxies. Check login and transfer separately. |
| Recovery | **At most 15 minutes** of lost writes and **30 minutes** to restore play | Restore the published small-network dataset on a clean machine and check the recovered world. |

For the proposed test to pass, all three steady runs must meet the active-play and correctness targets on the budget VPS. Verify idle memory, reset, enforcement and recovery separately. Publish failures as well as passes.

1. **Set up ten groups.** Rotate demand across them and let idle games scale to zero. Run the proxy, lobby parkour, both reference minigames, pack host, Kraken, moderation and Studio on the VPS. Generate load elsewhere.
2. **Exercise real paths.** Repeat three 30-minute runs with 100 connected bots. Start with 50 in the lobby, 24 in each of two arena processes and two waiting for seats. Cycle parties through pack downloads, queues, switches, movement, combat, chat, results and reconnects. Publish and roll back a map while matches run. Check for zero double admissions, lost committed results or unexpected disconnects.
3. **Find the limit.** Separately, stop a replica and record fallback, replacement time and affected sessions. Raise load until a target fails. Report sustainable concurrency and the first bottleneck.
4. **Make the comparison repeatable.** Publish builds, machine specifications, maps, view and simulation distances, bot scripts, replica and match counts, and per-run measurements. Replay equivalent work on unmodified Pumpkin and a JVM baseline. Describe feature gaps. Price each at the smallest tested size that passes. Date the prices, list exclusions and show monthly cost and cost per connected player-hour as demand varies.

Ten groups test the range of workloads. Separately, recompute the [35-process planning model](requirements/cloud.md#cl-051-planning-fixture) with three entry hosts. Its provisional resource budgets put the previous design at about **€2,605/month** and Atoll at **€1,120/month**. Keep these projections separate from measured usage, reserved capacity and the one-VPS result.

## Evidence

- [`docs/ROADMAP.md`](ROADMAP.md) defines the demo (20), benchmarks (29–30, 50), sanction timing (82) and acceptance (93, 98–100).
- [`docs/architecture/crate-map.md`](architecture/crate-map.md) defines the runtime boundaries, shared operations, Rust stack and default deployment. [`Pumpkin-MC/Pumpkin/assets/game_version.json`](../vendor/pumpkin/assets/game_version.json) records the pinned protocol, world and pack versions.
- [`docs/requirements/README.md`](requirements/README.md) maps each step to its checks, including PL-001–008 for local operation, AI-009–015 for approvals and MD-011 for live bans.
- [`docs/requirements/cloud.md`](requirements/cloud.md) CL-041 and CL-047–051 cover recovery, idle memory, cost and scale. The table above breaks out anonymized aggregates from the Atoll cloud study, sections 2.2–2.3. CL-051 also includes messaging and other services.
- [`docs/requirements/runtime.md`](requirements/runtime.md) RT-027 and RT-040–044 define reset and tick benchmarks. The VPS price ceiling, load mix and run protocol above are proposals for step 99.
