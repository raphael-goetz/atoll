# Benchmarks per distro

One command starts every server distro and a proxied network, puts 20 and then
100 bots on each, and records memory, CPU, tick times and the work done per
player. Two more commands measure [100 animated figures](#animated-figures) and
[a whole network on one host](#a-network-on-one-host). This page describes the
method, [how to repeat every run](#every-run) and how a new run is checked against
the committed baseline. [Performance](performance.md) explains where the
CPU time goes and what was done about it.

```sh
cargo xtask bench --suite distros
```

The command builds the shipped release binaries and the bot driver, then runs
three interleaved rounds. It writes one JSON record per scenario, bot count and
round to `target/atoll-bench/results.jsonl` and the tables to
`target/atoll-bench/summary.md`.

## Results

Measured on 26 December 2026. These are **historical measurements of earlier
builds**. The three builds were never published. Their dated labels distinguish
the comparison, the network load test and its retest. The records retain the
binary digests. Repeat the tests on a public revision before attributing these
figures to it.

The runs were planned for a quiet machine. Other work ran during the evening
[idle measurements](#the-network). A range in brackets accompanies the median
of repeated rounds. A single round has no range. Use
`cargo xtask bench --results <file>` to print tables from the committed records.

| Target | Result | Met? |
|---|---|---|
| 20 ticks per second, tick p95 below 40 ms and p99 below 50 ms ([vision](../vision.md)) | 100 bots on one server: the slowest profile has a p95 of 9.0 ms and a p99 of 9.8 ms (10.9 ms in its worst round). No tick missed its deadline | **Met on single servers**, in windows of 12 seconds |
| p95 of content work below 5 ms per tick for 100 figures with 12 bones and 50 bots ([CT-060](../requirements/content.md)) | 11.5 ms (11.5–11.5) | **Missed**, by a factor of 2.3 |
| Below 256 MiB for the idle platform ([CL-047](../requirements/cloud.md#acceptance-and-affordability)) | 255 MiB after five minutes without a game server at `2026-12-26-retest`: `control` 149, node 106. The earlier `2026-12-26-load` had 220 and 230 | **Met by 1 MiB**, in one run |
| A network on a rented VPS with 4 virtual CPUs and 8 GiB ([CL-050](../requirements/cloud.md#cl-050-single-host-fixture)) | With 400 bots 2.65 CPU threads and 2.2 GiB, and no target broke. With 600 the connection limit of 512 broke first | **Open.** [Two 30-minute runs](#thirty-minutes) with 100 bots lost two connections and zero respectively. Four groups ran on four desktop threads with a placeholder Studio bundle. The full test still needs a rented server, ten groups, three runs, external bots, tick p95, parties, packs, a rollout and rollback, failure recovery and saturation |
| Repeated 30-minute runs per profile, with cold and warm starts ([RT-041](../requirements/runtime.md#measurements-and-provisional-budgets)) | Not measured | **Open** |
| Comparison with the unmodified engine ([RT-042](../requirements/runtime.md#measurements-and-provisional-budgets)) | Not measured | **Open** |

| Part | Hardware and system |
|---|---|
| CPU | AMD Ryzen 9 5900X, 12 cores and 24 threads, x86_64 |
| CPUs used | Servers on CPUs 0 to 3, which are two cores with two threads each. Bots on CPUs 8 to 15. The [comparison with Paper](performance.md#atoll-against-paper-and-velocity) uses CPUs 0 to 7 for the servers, the one [on two threads](performance.md#the-same-network-on-two-cpu-threads) CPUs 0 and 1 |
| Memory | 23.5 GiB available to the system under test (`machine.memory_gib` in the [records](benchmarks/compare.jsonl)) |
| System | Ubuntu 24.04 under WSL 2 |
| Build | Distros, figures and the Paper comparison used `2026-12-26-comparison` in the release profile. The network on one host is `2026-12-26-load` for the load steps and first long run, then `2026-12-26-retest` for the second long run. |

This is a desktop processor, not a rented server. Its threads are probably faster
than the virtual CPUs of a small VPS.

### Server distros

Three rounds, [39 records](benchmarks/distros-a.jsonl). Idle memory is before the
first bot joins. The 100 bots join the servers that already hold 20.

| Scenario | Bots | Process | Idle MiB | Loaded MiB | CPU ms per player-second | Tick p50 ms | Tick p95 ms | Tick p99 ms |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| `lobby` | 20 | server | 80 (80–82) | 110 (84–112) | 1.46 (1.42–1.50) | 0.4 (0.4–0.4) | 0.7 (0.6–0.9) | 0.8 (0.6–1.1) |
| `lobby` | 100 | server | 80 (80–82) | 148 (124–149) | 1.63 (1.58–1.63) | 2.3 (2.2–2.3) | 3.2 (3.1–3.3) | 4.9 (3.3–5.0) |
| `arena` | 20 | server | 80 (75–80) | 183 (178–183) | 2.25 (2.12–2.29) | 0.8 (0.7–0.8) | 1.2 (1.1–1.2) | 1.3 (1.3–1.4) |
| `arena` | 100 | server | 80 (75–80) | 330 (324–332) | 3.83 (3.80–3.88) | 5.4 (5.3–5.5) | 7.6 (7.3–8.0) | 9.6 (8.2–9.7) |
| `build` | 20 | server | 82 (81–82) | 172 (171–173) | 2.79 (2.79–2.83) | 0.9 (0.9–0.9) | 1.7 (1.6–1.7) | 1.9 (1.8–1.9) |
| `build` | 100 | server | 82 (81–82) | 313 (313–314) | 2.93 (2.88–2.93) | 5.1 (5.0–5.1) | 6.8 (6.7–6.8) | 7.9 (7.8–8.0) |
| `survival` | 20 | server | 77 (77–82) | 164 (163–168) | 4.50 (4.42–4.50) | 2.7 (2.7–2.8) | 3.7 (3.7–3.8) | 4.0 (3.9–4.1) |
| `survival` | 100 | server | 77 (77–82) | 312 (311–313) | 3.38 (3.31–3.44) | 6.7 (6.6–6.9) | 9.0 (8.9–9.0) | 9.8 (9.7–10.9) |
| `survival-terrain` | 20 | server | 83 (83–83) | 246 (242–255) | 3.46 (3.12–3.71) | 2.2 (1.9–2.4) | 3.2 (2.7–3.4) | 3.8 (3.1–3.9) |
| `dev` | 20 | server | 82 (77–82) | 160 (157–161) | 3.04 (3.04–3.46) | 1.9 (1.8–2.2) | 2.6 (2.5–3.0) | 3.0 (2.7–3.3) |
| `dev` | 100 | server | 82 (77–82) | 299 (298–300) | 2.67 (2.63–2.78) | 5.6 (5.6–6.1) | 7.5 (7.2–7.9) | 8.1 (8.0–9.3) |
| `atoll-proxy` | 20 | proxy | 20 (20–20) | 42 (41–45) | 2.17 (2.12–2.17) | — | — | — |
| `atoll-proxy` | 20 | lobby | 81 (81–82) | 149 (148–151) | 3.04 (3.04–3.08) | 2.1 (2.0–2.1) | 3.0 (2.8–3.3) | 3.6 (3.3–3.9) |
| `atoll-proxy` | 20 | arena | 81 (81–82) | 138 (137–138) | 2.79 (2.63–2.88) | 1.8 (1.7–1.8) | 2.7 (2.6–2.7) | 3.7 (3.5–3.8) |
| `atoll-proxy` | 100 | proxy | 20 (20–20) | 86 (83–86) | 2.48 (2.34–2.48) | — | — | — |
| `atoll-proxy` | 100 | lobby | 81 (81–82) | 232 (228–234) | 2.31 (1.97–2.35) | 5.6 (5.2–5.7) | 7.6 (7.0–8.2) | 8.9 (8.2–9.6) |
| `atoll-proxy` | 100 | arena | 81 (81–82) | 177 (177–178) | 1.28 (1.27–1.36) | 3.7 (3.6–3.7) | 5.6 (5.3–5.6) | 6.7 (6.3–7.1) |

- **Memory.** A server needs about 80 MiB before anybody joins and between 148 and
  330 MiB with 100 bots.
- **CPU.** 100 bots cost a single server 0.16 to 0.38 of a CPU thread. With the
  proxy, all three processes together use 0.60.
- **Ticks.** No server missed a deadline in any round.

What each bot received per second:

| Scenario | Bots | Packets | KB |
|---|---:|---:|---:|
| `lobby` | 20 | 210 (210–210) | 2.6 (2.6–2.6) |
| `lobby` | 100 | 1,023 (1,022–1,026) | 13.1 (13.0–13.1) |
| `arena` | 20 | 887 (836–933) | 10.0 (9.5–10.5) |
| `arena` | 100 | 4,227 (4,185–4,244) | 47.9 (47.6–48.1) |
| `build` | 20 | 321 (321–321) | 5.1 (5.1–5.1) |
| `build` | 100 | 1,441 (1,440–1,441) | 17.1 (17.1–17.1) |
| `survival` | 20 | 1,129 (1,108–1,160) | 14.0 (13.7–14.3) |
| `survival` | 100 | 3,107 (2,928–3,140) | 37.8 (35.6–38.7) |
| `survival-terrain` | 20 | 739 (573–790) | 6.5 (4.6–6.6) |
| `dev` | 20 | 717 (644–747) | 9.6 (8.7–9.6) |
| `dev` | 100 | 1,471 (1,350–1,472) | 19.1 (17.7–19.2) |
| `atoll-proxy` | 20 | 600 (581–618) | 12.0 (11.7–12.1) |
| `atoll-proxy` | 100 | 1,758 (1,683–1,945) | 24.2 (24.1–26.6) |

### 100 figures

Three rounds of 60 seconds with 50 bots, [6 records](benchmarks/figures.jsonl).

| | 100 figures | No figures |
|---|---:|---:|
| Content p50 ms | 7.7 (7.6–7.7) | 0.01 (0.01–0.01) |
| Content p95 ms | **11.5 (11.5–11.5)** | 0.02 (0.02–0.02) |
| Content p99 ms | 11.8 (11.8–11.8) | 0.02 (0.02–0.02) |
| Whole tick p95 ms | 13.2 (13.1–13.4) | 1.5 (1.5–1.6) |
| Whole tick p99 ms | 14.0 (14.0–14.1) | 1.9 (1.8–2.1) |
| Loaded MiB | 136 (132–137) | 122 (121–122) |
| CPU ms per player-second | 7.69 (7.68–7.79) | 1.64 (1.62–1.65) |
| Packets per player-second | 18,672 (18,672–18,678) | 574 (573–574) |
| KB per player-second | 1,379 (1,379–1,379) | 7.6 (7.6–7.6) |

The target of 5 ms is missed: even the median is above it. The server still ran 20 ticks
per second without a missed deadline.

**The traffic is high, too.** Each bot received 1.38 MB per second, about
11 Mbit/s. All 50 together received about 550 Mbit/s. In this test every bone turns in every
tick and every bot sees all 60,000 displays, so it is close to the worst case.

The histogram behind the percentiles has steps of 20 %. The p95 lies between 9.8 and
11.8 ms. The program that recorded these files refuses the three records without
figures, because their number of displays is empty instead of 0. That
check is repaired, and the numbers were not affected.

### The network

One `atoll up` on four CPU threads ran a lobby, two arenas with a match of 16 each and a
survival server, next to the control plane, proxy and waiting room.

**Without a game server it used 220 MiB** after five minutes: 130 MiB in `control`, which is the
control plane, API, Studio, proxy and waiting room, and 90 MiB in the node. The target is 256 MiB. This
is one run, and the figure stands in [its records](benchmarks/host.jsonl) under `host.idle`.
One second after the start of the later run it was 236 MiB. The load steps in the older file are not used,
because a crowd on one block killed bots over and over in them.

In the evening the same build used 230 MiB after five minutes. The later build
`2026-12-26-retest` used 255 MiB, 149 in `control` and 106 in the node
([both records](benchmarks/host-idle.jsonl)). Only the samples without game
servers count here because other work ran on the machine. The cause of the
25 MiB difference is unknown.

In the separate load test, bots joined in steps. Each step was measured once, for two minutes
([5 records](benchmarks/host-max.jsonl)). The bots ran on the same machine, on other CPUs.

| Bots asked for | Connected | In the waiting room, median | CPU threads of 4 | Memory MiB | Mbit/s to all bots | Deaths | First broken target |
|---:|---:|---:|---:|---:|---:|---:|---|
| 100 | 100 | 0 | 0.60 | 1,422 | 15 | 318 | none |
| 200 | 200 | 0 | 1.06 | 1,666 | 36 | 539 | none |
| 300 | 300 | 0 | 1.74 | 1,946 | 74 | 825 | none |
| 400 | 400 | 0 | 2.65 | 2,229 | 127 | 1,316 | none |
| 600 | 512 | 263 | 2.11 | 2,393 | 80 | 873 | 88 bots without a connection |

Every server ran 20 ticks per second in every step. The most late ticks were 0.22 % on one
server, below the target of 1 %. No bot lost its connection while it stood on a server.

**The first limit was a setting, not the machine.** The proxy accepts 512 connections by default. `atoll up`
uses that default and has no option for it, so its users cannot raise the limit today. The
separate `atoll-proxy` can, with [`max_connections`](../../crates/atoll-proxy/README.md).

**The step with 600 bots says nothing about 512 players.** About half of the connected
bots stood in the waiting room, so fewer played than in the step with 400.

- Known: each of the two servers that bots wander between was configured for 620 players, so their player limit did not stop them.
  While somebody waits, a new arrival has to wait as well. A waiting player checks once a
  second whether it is their turn, and they enter one after the other. Bots left for the other server
  1.6 times a second, and each of them came back as a new arrival.
- Inferred: the line grew because arrivals came faster than it moved. What started it is not known.

By process:

| Process | CPU threads, 100 | 200 | 300 | 400 | MiB, 100 | 200 | 300 | 400 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `control` | 0.29 | 0.56 | 0.97 | 1.47 | 367 | 527 | 721 | 908 |
| Lobby | 0.06 | 0.16 | 0.32 | 0.60 | 107 | 118 | 127 | 141 |
| Survival | 0.06 | 0.13 | 0.24 | 0.37 | 171 | 241 | 319 | 402 |
| Two arenas together | 0.19 | 0.19 | 0.19 | 0.20 | 316 | 319 | 318 | 318 |
| Node and four monitors, one per server | 0.02 | 0.02 | 0.02 | 0.02 | 461 | 461 | 461 | 461 |

- **`control` is the largest part**, with 2.8 to 3.7 CPU ms per player-second. Its memory grew from step to
  step. Both time and players can cause that here, because the steps ran one after the other. See [Thirty minutes](#thirty-minutes).
- **What the bots do.** 32 fight in the arenas, two wait for a match, and the others start two thirds in the lobby
  and one third in survival. In the lobby they walk, sprint, jump and chat, in survival they stand. About every five
  minutes they change between the two. Fighters die and come back by design. Deaths also rose with the
  number of bots while the attacks stayed at about 6,400, so bots died outside the arenas too. Why is not known.
- The run checks lost bots, the waiting room, 20 ticks per second, late ticks and 8 GiB of
  memory. It cannot check the tick p95.
- What else is missing is listed under [A network on one host](#a-network-on-one-host).

#### Thirty minutes

The same network ran twice for 30 minutes with 100 bots, on 26 December 2026
([both records](benchmarks/host-long.jsonl)). **The first run lost two bots, the second, with repairs, none.**

| | First run, `2026-12-26-load` | Second run, `2026-12-26-retest` |
|---|---:|---:|
| Bots that joined, of 100 | 100 | 100 |
| Refused joins | 0 | 0 |
| Lost connections, target 0 | **2** | 0 |
| Reconnects to change the server | 373 | 364 |
| Deaths | 6,980 | 6,909 |
| In the waiting room, median and most | 0, 0 | 0, 0 |
| Ticks per second, every server | 20.0 | 20.0 |
| Late ticks | 0 | 4 in survival (0.01 %), 0 elsewhere |
| CPU threads of 4 | 0.66 | 0.91 |
| CPU ms per player-second | 6.6 | 9.1 |
| Memory at the end, all processes, MiB | 1,587 | 1,581 |
| Clock against the hardware clock | 0.21 % off | 0.000 % off |

**What broke.** The first run missed its target, and its record is also refused for its clock.
Two faults were found afterwards. Both are proven, and they are the likely cause of the two losses. That they
caused these two is not proven, because the log of the run is gone.

- A player who died in the moment of arriving was never confirmed. After 30 seconds the connection
  ended. The server now remembers that the world was loaded, and the proxy passes the respawn on.
- The login limit kept running while a seat waited for a slow control store. A player who already stands in the world is
  now kept.

A third fault showed in a run beside other work on the same disk: all game servers ended at once, because
the answers of their monitors waited more than two seconds for the disk. A server in play now waits up to 30 seconds
for its monitor, and the monitor answers while the disk is blocked. The limits are in
[When the disk is blocked](backups.md#when-the-disk-is-blocked).

The second version contains the repairs of all three. It also contains everything else that was merged between
the two versions, such as live content updates and data erasure. Later changes to logins and the waiting room are not in it.

**CPU.** The second run used 39 % more CPU for the same load, and the bots' own program needed 28 % more. The
machine was probably slower in that half hour, so the difference does not show whether the new version costs more or less.

**Memory after 30 minutes**, against the [step of two minutes](benchmarks/host-max.jsonl) with 100 bots, in MiB:

| Process | 2 minutes, `2026-12-26-load` | 30 minutes, `2026-12-26-load` | 30 minutes, `2026-12-26-retest` | Peak of that run |
|---|---:|---:|---:|---:|
| `control` | 367 | 455 | 458 | 458 |
| Survival | 171 | 239 | 248 | 248 |
| Lobby | 107 | 114 | 117 | 117 |
| Arenas | 157 and 159 | 159 and 159 | 146 and 166 | 147 and 166 |
| Node | 100 | 100 | 86 | 110 |
| Monitors, each | 90 to 91 | 90 to 91 | 74 to 96 | 93 to 99 |

`control` and survival were larger after 30 minutes than after two, with the same number of bots and the same version.
So time adds to their memory, and both ended at their peak. Whether they stop growing is not known. Players add
to it as well: `control` had 908 MiB in the step with 400 bots, which came minutes after the one with 100.

Ten seconds after its start and without a game server, the second version used 261 MiB, the first 237. The target of
256 MiB applies after five minutes. By then the second version used [255 MiB](#the-network).

## Scenarios

Each distro scenario runs the profile's own view distance, simulation distance,
workers and capabilities ([Server distros](distros.md)). Its bots ask for that
view distance: 6 chunks in `lobby`, `arena` and `dev`, 8 in `survival` and 10 in
`build`. `atoll-proxy` uses 4 for both, like the comparison with Paper. The load is defined in
[suite.rs](../../crates/atoll-testkit/src/bin/atoll-bench/suite.rs).

| Scenario | World | Load |
|---|---|---|
| `lobby` | Published superflat map, read-only | 35 % walk, 15 % sprint, 15 % jump, 35 % stand and look around |
| `arena` | The same map in the arena's primary world | 60 % fight, 15 % sprint, 15 % jump, 10 % walk |
| `build` | The profile's flat world, generated and saved | 70 % fly across 128 by 128 blocks, 30 % stand. All are spectators |
| `survival` | Superflat instead of generated hills, with mobs, weather, daylight and saving | 30 % walk, 15 % sprint, 15 % jump, 20 % fight, 20 % stand |
| `survival-terrain` | The profile's generated world | 20 bots join and stand |
| `dev` | The profile's flat world, creative mode | 50 % place and break blocks, two edits a second each, as operators because spawn protection stops others; the rest walk, sprint, jump or stand |
| `atoll-proxy` | `atoll-proxy` with modern forwarding in front of two flat servers | The mixed load of [Performance](performance.md#method), with `/server` switches |

Bots also chat: every 30 s on average, every 60 s in the arena.

**The floor.** The lobby and arena profiles start on empty air without a map,
and the server rightly kicks a walking player there for floating. The driver
therefore publishes a small lit superflat map once and both profiles serve it
read-only, the way they serve a real map. The flight check is unchanged.

**What the bots cannot do yet.**

- They do not read terrain, so they cannot walk over generated hills. That is
  why `survival` runs on a flat world, and `survival-terrain` measures only
  joining, standing and idle memory.
- A standalone build server admits spectators only. Builders need a project
  host that grants the role ([Hosting a build project](distros.md#hosting-a-build-project)).
  `build` therefore measures flying visitors. `dev` covers placing and breaking.
- A match needs a control plane to create it. `arena` measures the profile with
  all players in its primary world, not several match worlds side by side.
- They do not mine, craft, open containers or fight mobs. Mobs do attack them.

## Animated figures

`--suite figures` answers whether 100 animated figures with 12 visible bones each
fit into a tick while 50 bots look at them ([CT-060](../requirements/content.md)).
The target is a p95 below 5 ms of content work per tick.

It runs two scenarios. `figures` is the lobby profile on the published floor with
100 figures in a square 18 blocks wide. Every bone turns in every tick. The bots
walk around them with the load of `lobby`, all within the tracking range of 64
blocks. `figures-none` is the same server and load without figures.

| Reported | Meaning |
|---|---|
| Content p50, p95, p99 | Content commands plus the event at the end of the tick, in which figures and scenes move |
| Active displays | One per bone and bot that sees it: 60,000 |
| Updates per display and second | 20 within 16 blocks of a figure, 5 farther away |
| Figure packets | Packets the figures queued. The total packets and bytes per bot are in the traffic table |
| Memory, CPU and ticks | As in every scenario |

A record is refused if the bots did not see all 60,000 displays at the start and at
the end of the window, or if the content time of more than 5 % of the ticks was not
read.

- A release server places figures only from published content. This server is
  the benchmark's own program in a process of its own: the same engine and
  profile, with figures from code. Its memory differs from `atoll-server`, so
  compare it with `figures-none` only.
- The engine's own content timer leaves out the figures. The server
  therefore reads the time of each tick 200 times a second and counts every tick once.
- Memory allocations are not counted. The figures have no hitboxes, sounds or
  resource pack, and the bots do not draw them.

## A network on one host

`--suite host` starts one network with `atoll up`, as an operator does, and asks
how many players it carries on the CPUs of `--server-cpus`
([CL-050](../requirements/cloud.md#cl-050-single-host-fixture)).

1. **Idle.** The bundled lobby is scaled to zero. After five minutes the resident
   memory of every process that is left is added up
   ([CL-047](../requirements/cloud.md#acceptance-and-affordability), target below
   256 MiB). Control plane, API, Studio, proxy and waiting room are one process,
   `control`, so the proxy has no number of its own. The node is the second one.
2. **Setup.** The driver creates two games from the capture template, tests and
   deploys them. A deployment runs on the development profile, so the driver stops
   that server and publishes the same game and map for the arena profile. Then it
   starts a lobby and a survival server. It uses the operations of the command line,
   as an operator would.
3. **Load.** The bots join in steps, by default 50, 100, 150 and 200, to the same
   processes. The 32 fighters come first. The others join when all fighters are on
   their servers, or after 150 seconds without them, and such a record is refused.
   The warm-up starts when nobody is left in the waiting room, at the latest after
   another 150 seconds. After each step the driver compares the targets of [the vision](../vision.md) and
   stops at the first step that breaks one. The record names the target that broke
   first in this order: lost or refused bots; bots that stand in the waiting room for
   half of the window; for each server 20 ticks per second and less than 1 % late
   ticks; 8 GiB for all processes. If one step breaks several, the record lists all
   of them.

| Bots | What they do |
|---|---|
| 32 | Queue for a match, are moved into one of two arenas and fight there, 8 against 8 |
| 2 | Wait in the queue for a match that has no free server |
| Two thirds of the rest at the start | Walk, sprint, jump, chat and stand in the lobby |
| One third of the rest at the start | Stand, look around and chat in survival |

The bots in the lobby and in survival leave for the other server every five minutes
on average, over a new connection. The longer a run lasts, the more evenly they are
spread over both. All processes of the tree count: each has a row
by name, and `all processes` holds the sum.

**What it does not cover of the fixture.**

- An arena holds 16 players here instead of 24, because a match of the
  template has at most two teams of eight. More bots go to the lobby and survival.
- Both arenas run the capture template. The ring template and the parkour are not
  played. The match lasts longer than the run, so no round ends and no
  result is settled.
- A bot that has to wait for a place lands in the lobby, also if it asked for
  survival, because the waiting room only leads to a lobby.
- Moves between the lobby and survival are reconnects. They need the network's
  reconnect grace turned off, because within it the proxy leads a returning player
  to the old server or a lobby. So nobody returns to a seat that was kept. The only switch on an open
  connection is the one from the queue into a match.
- There are four groups instead of ten and no scale-to-zero for idle games.
- No parties, no resource packs, no map rollout or rollback, and no failure of a
  replica. The load generator runs on the same machine, on other CPUs.
- Studio has a placeholder bundle, and nobody opens it. Backups do not run.
- Costs are in the [cost report](costs.md), not in the records.

**What limits the numbers.**

- `atoll up` clears the environment of its servers, so they write no stats file.
  Ticks come from the server list of the control plane, which a server updates
  every ten seconds. Late ticks are a counter and exact: a late tick is one that
  ended after the next one was due. Ticks per second are the mean of about twelve
  reports in a window of 120 seconds.
- There is no tick percentile. A report holds the length of one tick, taken at a
  fixed place of the tick grid, which misses single slow ticks. The target of a p95
  below 40 ms is therefore not checked.
- The driver reads the server list every second and the queue every five, which the
  control plane has to answer.
- The waiting room lets in about one player per second, and while somebody waits
  there, everybody who joins has to wait as well. Many moves at once can build a line
  that does not end. The record holds how many waited.
- The driver sets the network budget and local node capacity to leave 2 CPUs
  and 2 GiB for reservations after headroom. The four servers fill that space.
  The reservations do not cap actual process use.
- `all processes` adds up resident memory. Pages that several processes share, such
  as the program itself, count once in each, so the sum is an upper bound.
- The lobby is the bundled platform of nine by nine blocks, so all its players see
  each other. The survival terrain has hills, so the bots stand there. They all join
  on one block, where the engine hurts players in a crowd. Before each warm-up the
  driver therefore spreads them over 100 by 100 blocks around the spawn with
  `spreadplayers`, and fails the step if they do not stand apart. Bots that come
  over from the lobby during a step are spread before they are a crowd.

## Separate CPUs

Bots on the same CPUs take time from what they measure. On Linux, two options keep
them apart:

```sh
cargo xtask bench --suite distros --server-cpus 0-3 --bot-cpus 8-15
```

Every measured process, with everything it starts, runs on the first set and the
driver with its bots on the second. The driver then uses one thread per CPU of its
set, eight at most, instead of four. The sets must not overlap. Servers that
the driver starts itself choose their thread counts from the CPUs they may use, as on
a machine with that many. In `host` the node sets them from each server's
reservation. Both sets
stand in every record. Records with different sets are never combined, and a
check does not gate timing against a baseline with other sets. The two sets still
share the memory bandwidth and, on most processors, the last cache level.

Two CPU numbers can be the two threads of one core. Look at `lscpu -e` first and
never split a core between the two sets. On the machine above, Linux
reports CPUs 0 to 3 as two cores with two threads each, which is also what a small VPS
with four virtual CPUs usually has. It runs under WSL, where Windows may move these
CPUs to other cores.

## Every run

The minutes are calculated from the windows and rounds, without the release build.
"Step" is the roadmap step that the run answers.

| Run | Command after `cargo xtask bench` | Minutes | Answers | Step |
|---|---|---|---|---|
| Distros | `--suite distros --server-cpus 0-3 --bot-cpus 8-15` | 25 | Memory, CPU and ticks per profile at 20 and 100 bots | 30 |
| Baseline | The same twice, with `--run a --out a` and `--run b --out b` | 50 | The spread between runs, and a baseline from both | 30 |
| Figures | `--suite figures --server-cpus 0-3 --bot-cpus 8-15` | 10 | The content time of 100 figures in front of 50 bots | 50 |
| Host | `--suite host --repeat 1 --server-cpus 0-3 --bot-cpus 8-15` | 20 | Idle memory, and the first target that breaks as bots join | 99, and 30 for idle memory |
| Host, long | `--suite host --bots 100 --repeat 3 --duration 1800 --server-cpus 0-3 --bot-cpus 8-15` | 120 | Whether 100 bots hold for three times 30 minutes | 99 |
| Comparison | `--scenarios atoll,paper,atoll-proxy,velocity --steps --repeat 2 --warmup 90 --duration 60 --server-cpus 0-7 --bot-cpus 8-15` with the [Java options](performance.md#paper-comparison) | 50 | Atoll against Paper and Velocity | 30 |
| Two threads | `--scenarios atoll-proxy --steps --bots 100,150,200 --repeat 1 --warmup 90 --duration 60 --server-cpus 0-1 --bot-cpus 8-15`, then the same with `velocity` and the Java options | 20 | How many players [two CPU threads](performance.md#the-same-network-on-two-cpu-threads) carry | 30 |

`host` also builds `atoll` and the game templates. It uses the ports from
`--port-base` to 29 above it. The comparison gives both sides eight CPUs, because
its proxied scenarios run two servers and a proxy at once. It has two rounds. If each
runs with its own `--out`, `--results` with both files gives the table.

## Plan for the quiet window

Nothing else may run on the machine. Build first, so that the window is not spent on
it: `cargo xtask bench --suite host --results /dev/null` builds every program and
measures nothing. Then run in this order. Each command gives a complete answer, so
the window can end after any of them. Give each its own `--out`, because results are
appended.

| Order | Command after `cargo xtask bench` | Minutes | Total |
|---|---|---|---|
| 1 | `--suite distros --run a --out target/quiet/a --server-cpus 0-3 --bot-cpus 8-15` | 25 | 25 |
| 2 | `--suite figures --out target/quiet/figures --server-cpus 0-3 --bot-cpus 8-15` | 10 | 35 |
| 3 | `--suite host --repeat 1 --out target/quiet/host --server-cpus 0-3 --bot-cpus 8-15` | 20 | 55 |
| 4 | The comparison above with `--out target/quiet/compare` | 50 | 105 |
| 5 | `--suite distros --run b --out target/quiet/b --server-cpus 0-3 --bot-cpus 8-15` | 25 | 130 |
| 6 | `--suite host --bots 100 --repeat 3 --duration 1800 --out target/quiet/host-long --server-cpus 0-3 --bot-cpus 8-15` | 120 | 250 |

After 1 and 5, [combine both runs into the baseline](#check-a-run-against-the-baseline).
A refused record names its reason; repeat only that round with `--rounds`.

## Method

- **Order.** A round runs every scenario once. Rounds repeat, so a slow phase of
  the machine reaches all scenarios instead of one.
- **Steps.** A scenario starts its processes, waits one second and measures three
  seconds without players. Then 20 bots join, warm up for 12 s, because the
  longest walk to a place takes nine, and are measured for 12 s. Then 80 more join the same processes, with the same warm-up and
  window. Memory at 100 bots therefore includes what the first step allocated.
- **What was measured.** Atoll records identify the build and binary digests.
  New runs default to the Git revision. The historical records use dated labels.
  Comparison records also identify Paper and Velocity versions and digests,
  the Java runtime and the heaps. Records that differ in one of them
  are never combined in a table or baseline, and neither are records of two
  machines. The machine stands above the tables. A check compares a new Atoll build
  with the baseline's.
- **Fresh worlds.** Every session starts in an empty directory. Atoll generates
  and saves its terrain. A Paper or Velocity session starts from a new copy of the
  prepared directory without worlds, player data and logs, so Paper generates its
  terrain as well. Bots finish a jump before they switch or leave, and a bot that
  appears above the known floor of the flat world falls first.
- **Seeds.** Every bot's movement, chat and targets come from a generator seeded
  with its number. Network and scheduler timing still vary, and mobs spawn at
  random.
- **CPU and memory** come from the operating system: `/proc/<pid>/stat` and
  `/proc/<pid>/status` on Linux, `ps` on macOS. CPU ms per player-second is user
  and system time divided by the connected bot-seconds. It equals the cores that
  1,000 such players need. In the proxied scenario every process is divided by
  all players.
- **Ticks** come from the server's `atoll_tick_work_seconds` histogram, whose last
  bound is 1.95 s. A percentile beyond it is reported as `above`, without a number,
  and gives no baseline. A tick has 50 ms. A missed deadline is a tick that finished after the next one was
  due. A window has about 240 ticks.
- **Counters** of a process come from a file that it replaces twice a second,
  with the time of writing. They are divided by the time between two files.
- **Work counters.** Packets and bytes are what the bots received. The compressed
  packets are those the bots inflated, so the sender compressed them. The proxy
  also counts its own frames, compressions and socket writes. The server has no
  counter for its socket writes.
- **Clock.** Every record holds two clock checks over the window. The wall clock
  may not move more than 100 ms against the monotonic clock: that finds a jump.
  It cannot find a wrong rate, because Linux applies one rate correction to both.
  So the monotonic clock may also not run more than 0.1 % faster or slower than
  the raw hardware clock (`CLOCK_MONOTONIC_RAW`), which has no such correction.
  A record outside either limit is refused. macOS has no raw clock here and
  stores no rate. A hardware clock that is wrong itself, for example inside a
  virtual machine, shows only against another machine: compare the start and end
  of a long run with a second computer.
- **Refused records.** A record counts only if the load happened. Otherwise the
  command fails, and neither a check nor a baseline accepts the record. It is
  refused if
  - a bot could not join, was kicked or lost its connection;
  - one position from the server did not decode since the session began. The bot
    cannot confirm it, and a server ignores the movement of such a player;
  - the bots did less than 70 % of the moves, attacks, finished edits or
    switches that their roles and tick rate should give. The driver derives that
    number from the constants the bots run with. Where only a few actions are
    expected, chance gets room: 3.5 standard deviations. An edit is finished
    when the server reports the changed block, because the server acknowledges a
    refused edit too;
  - the server corrected more than 2 % of the reported positions, or more than
    2 % of the switches of the session failed;
  - one packet that a bot answers or acts on did not decode since the session
    began, such as a keep-alive, a death or a changed block. Others, such as the
    movement of other players, are reported with their share and kinds.
    A record of an older driver has no kinds. It is refused above 0.1 %, unless
    `--kinds-from` names the results of a later run of the same programs that
    found no packet a bot acts on;
  - a server ran fewer than 19.5 ticks per second. Atoll counts its ticks in the
    window. Paper is asked for `tps` over RCON at the end of the window, and its
    average over the last minute counts. The driver therefore refuses a window
    shorter than 60 seconds for Paper, which would mix in the warm-up. Without
    an answer the record is refused. In `host`, slow ticks and lost bots are the
    answer and not a reason to refuse the step that broke a target;
  - the driver was too late for more than 2 % of the bots' ticks, or used more
    than 80 % of its threads.

  The summary shows these values for every scenario and bot count, and how often
  bots died, because a death costs the server work. It lists refused records with their reasons above the tables and leaves them out of the
  medians, and every row names its number of rounds. A session that fails leaves
  a record as well.

`--profile` adds a sampling profile per process, with `sample` on macOS or `perf`
on Linux. Without a usable profiler it says so and measures as usual. Do not
compare a profiled run with an unprofiled one.

## Check a run against the baseline

```sh
cargo xtask bench --suite distros \
  --check docs/architecture/benchmarks/distros-baseline.json
```

The committed baseline comes from [one run of three rounds](benchmarks/distros-a.jsonl), so the
spread between two runs is not known. It stores the median, the measured
spread and the tolerance of every metric. The spread is the difference between
the largest and the smallest round, divided by the median. The tolerance is 1.5
times that spread, at least 5 % for work counters and at least 10 % for memory
and timing. The check compares the median of the new rounds and fails if one
metric rises by more. A metric that spread by more than a third does not
reproduce: it is listed with `"gated": false`, reported and never gated.

No baseline is written from fewer than three rounds, or if one scenario and bot
count has another number of rounds than the others, or if the CPU time of one
process, or the packets or bytes per player-second, spread too much to be gated. The verdict of a check names the widest
tolerance it used, because a smaller regression than that can pass.

A decrease beyond the tolerance is printed for memory and timing, so that the
baseline can be renewed. For work counters it fails the check: fewer packets
mean that the load or the output changed. Record a new baseline if that was
intended.

- **On a hosted runner.** [bench.yml](../../.github/workflows/bench.yml) checks
  the work counters and memory at 20 bots. It does not gate timing, because other
  tenants share that machine. It is started by hand and has no schedule, because
  every run costs a release build on a hosted runner. It has not run there against this
  baseline yet, so whether the memory of another machine stays within the tolerance is not known.
- **Timing** is checked only if the records come from hardware equal to the
  baseline's, with the same CPU sets. They name it, so it does not matter where they are read. Run it there with nothing else running, best before a release
  and after changes to the tick, the network path or the proxy. `--gate timing`
  forces it elsewhere, which is only useful against a baseline from that machine.
- **On another machine** record your own baseline before the change and check
  after it:

```sh
cargo xtask bench --suite distros --write-baseline target/before.json
cargo xtask bench --suite distros --check target/before.json
```

To renew the committed baseline, best record two full runs on the quiet machine with
`--run a` and `--run b` and different `--out` directories, then combine them:

```sh
cargo xtask bench --suite distros --results a/results.jsonl,b/results.jsonl \
  --write-baseline docs/architecture/benchmarks/distros-baseline.json
```

`--rounds 1-2` runs only those rounds, so that a long run can be split. Raise
`VERSION` in `suite.rs` when a load changes, because old results are then not
comparable.
