# Benchmarks per distro

One command starts every server distro and a proxied network, puts 20 and then
100 bots on each, and records memory, CPU, tick times and the work done per
player. This page describes the method and how a new run is checked against the
committed baseline. [Performance](performance.md) explains where the
CPU time goes and what was done about it.

```sh
cargo xtask bench --suite distros
```

The command builds the shipped release binaries and the bot driver, then runs
three interleaved rounds. It writes one JSON record per scenario, bot count and
round to `target/atoll-bench/results.jsonl` and the tables to
`target/atoll-bench/summary.md`.

## Results

The results follow after a run on a quiet machine. Until then this page holds no
numbers.

They will come from this machine, with nothing else running on it:

| Part | Hardware and system |
|---|---|
| CPU | AMD Ryzen 9 5900X, 12 cores and 24 threads, x86_64 |
| Memory | 24 GB available to the system under test |
| System | Ubuntu 24.04 under WSL 2 |
| Build | The release profile of this repository |

The table will list, per scenario, bot count and process: resident memory
without players and under load, CPU ms per player-second, tick p50, p95 and p99,
missed deadlines, and packets, bytes, compressions and socket writes per
player-second. Each cell will show the median and the range over all rounds, and
a second table how far every metric spread within and between two full runs. The
raw records will be committed next to this page.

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

## Method

- **Order.** A round runs every scenario once. Rounds repeat, so a slow phase of
  the machine reaches all scenarios instead of one.
- **Steps.** A scenario starts its processes, waits one second and measures three
  seconds without players. Then 20 bots join, warm up for 12 s, because the
  longest walk to a place takes nine, and are measured for 12 s. Then 80 more join the same processes, with the same warm-up and
  window. Memory at 100 bots therefore includes what the first step allocated.
- **What was measured.** Every record names the Atoll commit with a digest of
  the binaries and, in a comparison, the versions and digests of Paper and
  Velocity, the Java runtime and the heaps. Records that differ in one of them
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
- **Ticks** come from the server's `atoll_tick_work_seconds` histogram. A tick
  has 50 ms. A missed deadline is a tick that finished after the next one was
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
  - more than 0.1 % of the play packets did not decode;
  - a server ran fewer than 19.5 ticks per second. Atoll counts its ticks in the
    window. Paper is asked for `tps` over RCON at the end of the window, and its
    average over the last minute counts. The driver therefore refuses a window
    shorter than 60 seconds for Paper, which would mix in the warm-up. Without
    an answer the record is refused;
  - the driver was too late for more than 2 % of the bots' ticks, or used more
    than 80 % of its four threads.

  The summary shows these values for every scenario and bot count. It lists
  refused records with their reasons above the tables and leaves them out of the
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

The baseline file is recorded together with the results and does not exist
before that. It stores the median, the measured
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
  tenants share that machine. It starts by hand only, until a baseline is
  committed. Then it can run every night.
- **Timing** is checked only if the records come from hardware equal to the
  baseline's. They name it, so it does not matter where they are read. Run it there with nothing else running, best before a release
  and after changes to the tick, the network path or the proxy. `--gate timing`
  forces it elsewhere, which is only useful against a baseline from that machine.
- **On another machine** record your own baseline before the change and check
  after it:

```sh
cargo xtask bench --suite distros --write-baseline target/before.json
cargo xtask bench --suite distros --check target/before.json
```

To renew the committed baseline, record two full runs on the quiet machine with
`--run a` and `--run b` and different `--out` directories, then combine them:

```sh
cargo xtask bench --suite distros --results a/results.jsonl,b/results.jsonl \
  --write-baseline docs/architecture/benchmarks/distros-baseline.json
```

`--rounds 1-2` runs only those rounds, so that a long run can be split. Raise
`VERSION` in `suite.rs` when a load changes, because old results are then not
comparable.
