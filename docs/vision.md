# Atoll’s vision

**Build the network you want. Keep the pieces that work when you outgrow the rest.**

Atoll should be a library of concepts that people can put together. Start
with a working network. Change a setting, open a recipe to see how it works,
replace one rule or take a library into a project of your own.

Suppose your team invents a quest. You should be able to bring its content
type, the rules that advance it and the page where staff work on it in one
folder, called a **part**. Later you might change what counts as a win while
keeping the editor, rewards and everyone's progress. Neither change should
require rebuilding Atoll. Our own parts must work the same way.

[Parts and recipes](adr/0015-parts-and-recipes.md) records that direction.
Today you can [check an example folder](../examples/parts/beacon-quests/README.md)
and see which pieces still need host support.

## Make Minecraft servers and networks affordable again

Atoll is a free, Rust-only game maker for Minecraft Java Edition. A small team should be able to run a lobby and several games on one inexpensive machine. When it fills up, they should know what ran out and what another node would buy them.

## What an empty server costs

Imagine a network with one lobby, four game servers, one survival server and 200 players at peak. On a quiet morning only a few people visit survival. If the team keeps every game ready, it still pays for enough capacity to run all six servers. Even empty worlds can take memory and CPU time.

Atoll aims to cut those costs by removing unused simulation, sharing processes across matches and embedding storage. Stopping an empty process frees capacity. The bill drops when the team can rent a smaller machine or give one up.

## Who Atoll is for

| Person or client | A task they can finish |
|---|---|
| Solo creator | Run `atoll up`, make an item and see it in game with its automatically served pack. |
| Small network team | Diagnose a growing queue, price extra capacity and upgrade servers while current matches finish. |
| Builder | Check spawns in a browser, share a revision and restore a previous map for the next match. |
| Moderator | Claim a case, inspect delivered messages, record a decision and answer a private support request. |
| AI agent | Use delegated access to draft a change, run bots and submit the change and results for review. |

## What comes with Atoll

The [roadmap](ROADMAP.md) gives acceptance checks for each step. The [glossary](glossary.md) explains the terms.

| Pillar | What Atoll provides | Steps |
|---|---|---|
| 1. Server runtime | Extend Pumpkin through world, tick and event hooks. The game host runs each match in an isolated WebAssembly component built with the Rust SDK. | 7–8, 21–22, 91–94 |
| 2. Content | Build and host packs automatically for custom items, blocks, furniture, animated Blockbench mobs, sounds, fonts, menus, heads-up displays and cinematics. | 31–50 |
| 3. Distros | Choose a specialized lobby, arena, build, survival or development server. Proxy limbo holds queued players without a game world. | 18, 23–30 |
| 4. Network manager | Run proxies and servers, route parties, reserve seats, manage queues and scale replicas on the local machine. Remote enrollment is experimental. | 14–18, 51–60 |
| 5. Kraken CMS | Version content and configuration, review changes, publish to an environment and track activation across servers in real time. | 61–70 |
| 6. Building and maps | Make reversible edits in game, explore a 3D map without joining, compare snapshots and release a reviewed map to server groups. | 75–80 |
| 7. Moderation and live support | Handle reports, evidence, sanctions, appeals and private conversations across server switches. | 81–90 |
| 8. AI and automation | Share an operation registry across the API, command line, Model Context Protocol (MCP) server and Tern, Studio’s optional assistant. Reserve protected decisions for people. | 10–13, 70, 94–96 |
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

- **Universal compatibility.** Target the latest Java Edition release supported by the Pumpkin pin. Bedrock players join [without a bridge](adr/0016-native-bedrock.md). Exclude loading JVM code and a guarantee of full vanilla parity.
- **A general hosting service.** Teams run their own networks. The node starts native processes. Container examples package Atoll, but there are no container or Kubernetes/Agones drivers. One machine carries no high-availability guarantee.
- **Mandatory mods or AI.** The reference games must work with a standard Java client and their packs. Authors must be able to work with AI disabled.

## What would count as success at v0.1?

[Step 99](ROADMAP.md) records a desktop experiment and a [cost projection](architecture/costs.md).
On four desktop threads, four groups ran twice for 30 minutes with 100 bots.
The [first run lost two connections and the second lost none](architecture/benchmarks.md#thirty-minutes).
Studio used a placeholder bundle. No node or replica failure was simulated.
**The rented VPS test and the full workload are still open.** The targets below
are provisional. [CL-050](requirements/cloud.md#cl-050-single-host-fixture)
defines the test for a virtual private server (VPS).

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

The separate [planning example](requirements/cloud.md#cl-051-planning-fixture) uses the six fictional servers above. It shows when a smaller resource budget changes the monthly bill. It makes no prediction about how many people a machine can serve.

## Evidence

- [`docs/ROADMAP.md`](ROADMAP.md) defines the demo (20), benchmarks (29–30, 50), sanction timing (82) and acceptance (93, 98–100).
- [`docs/architecture/crate-map.md`](architecture/crate-map.md) defines the runtime boundaries, shared operations, Rust stack and default deployment. [`Pumpkin-MC/Pumpkin/assets/game_version.json`](../vendor/pumpkin/assets/game_version.json) records the pinned protocol, world and pack versions.
- [`docs/requirements/README.md`](requirements/README.md) maps each step to its checks, including PL-001–008 for local operation, AI-009–015 for approvals and MD-011 for live bans.
- [`docs/requirements/cloud.md`](requirements/cloud.md) CL-041 and CL-047–051 cover recovery, idle memory, cost and scale.
- [`docs/requirements/runtime.md`](requirements/runtime.md) RT-027 and RT-040–044 define reset and tick benchmarks. The VPS price ceiling, load mix and run protocol above remain open under CL-050.
