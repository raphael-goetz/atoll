# Performance: CPU under play-like load

These are historical measurements of earlier builds. The Atoll build used
for the comparison was never published. Repeat the test on the public revision
before drawing conclusions about its performance. Memory, CPU and tick times per
distro are in [Benchmarks per distro](benchmarks.md).

## Atoll against Paper and Velocity

**With 100 bots, Atoll used 7.0 CPU ms per player-second and Paper 15.2. Behind a
proxy it was 8.9 for Atoll and 21.3 for Velocity with two Paper servers.** The
mean tick took 10.9 ms on Atoll and 15.7 ms on Paper.

This is **one round**, measured on 26 December 2026 on a desktop. The same
bot script produced different workloads. Paper ran on peaceful difficulty and
Atoll on normal. Only Atoll's players died and respawned. The bots could not
decode 25.8 to 30.2 % of packets from Paper and Velocity. Small differences
are hard to interpret without repeated runs.

View and simulation distance 4 on both sides. Terrain cost at larger distances is not
part of this comparison. All worlds are flat.

| Setup | Bots | Process | CPU ms per player-second | CPU threads used | Memory MiB | Mean tick ms |
|---|---:|---|---:|---:|---:|---:|
| `atoll` | 20 | server | 4.78 | 0.10 | 169 | 2.6 |
| `paper` | 20 | server | 7.57 | 0.15 | 2,592 (heap 2,048) | 2.0 |
| `atoll` | 100 | server | 7.00 | 0.70 | 312 | 10.9 |
| `paper` | 100 | server | 15.19 | 1.52 | 2,677 (heap 2,048) | 15.7 |
| `atoll-proxy` | 20 | proxy | 2.66 | 0.05 | 44 | — |
| | | lobby | 3.91 | 0.08 | 166 | 2.4 |
| | | arena | 2.66 | 0.05 | 154 | 2.0 |
| | | **all** | **9.22** | **0.18** | **365** | |
| `velocity` | 20 | proxy | 4.86 | 0.10 | 682 (heap 512) | — |
| | | lobby | 5.03 | 0.10 | 2,625 (heap 2,048) | 1.7 |
| | | arena | 4.91 | 0.10 | 2,609 (heap 2,048) | 1.5 |
| | | **all** | **14.79** | **0.30** | **5,915** | |
| `atoll-proxy` | 100 | proxy | 3.43 | 0.34 | 106 | — |
| | | lobby | 2.64 | 0.26 | 262 | 5.8 |
| | | arena | 2.81 | 0.28 | 230 | 6.4 |
| | | **all** | **8.88** | **0.89** | **598** | |
| `velocity` | 100 | proxy | 10.36 | 1.04 | 717 (heap 512) | — |
| | | lobby | 6.63 | 0.66 | 2,645 (heap 2,048) | 8.2 |
| | | arena | 4.35 | 0.43 | 2,625 (heap 2,048) | 5.9 |
| | | **all** | **21.34** | **2.13** | **5,987** | |

- **Memory is not a comparison.** Paper and Velocity touch their whole heap at the
  start, so their column shows the heap that was chosen, plus what Java needs beside it.
  The least memory they could run with was not measured.
- **Ticks.** Every server ran 20 ticks per second. Paper's mean is its own `/mspt`
  report for the last minute, Atoll's is over the window. With 20 bots Paper's
  ticks were shorter on every server. With 100 bots Atoll's were shorter on the single
  server and in the lobby, Paper's in the arena. Atoll's p95 with 100 bots on one server was
  13.8 ms and its p99 15.0 ms. Paper reports no percentiles; its longest tick in that minute was 46.8 ms.

What each bot received per second, and what it did in the window of 60 seconds:

| Setup | Bots | Packets | KB | Moves | Attacks | Switches | Deaths |
|---|---:|---:|---:|---:|---:|---:|---:|
| `atoll` | 20 | 1,349 | 16.6 | 948 | 14.0 | — | 73 |
| `paper` | 20 | 628 | 17.2 | 740 | 14.0 | — | 0 |
| `atoll` | 100 | 3,533 | 41.4 | 864 | 26.4 | — | 194 |
| `paper` | 100 | 2,687 | 79.7 | 777 | 27.0 | — | 0 |
| `atoll-proxy` | 20 | 773 | 12.3 | 840 | 14.6 | 0.80 | 50 |
| `velocity` | 20 | 237 | 7.9 | 752 | 11.0 | 0.65 | 0 |
| `atoll-proxy` | 100 | 2,066 | 28.2 | 862 | 18.2 | 1.00 | 241 |
| `velocity` | 100 | 1,260 | 40.3 | 778 | 20.6 | 0.95 | 0 |

Moves, attacks and switches are per bot. Deaths are the sum over all bots.

**What was not equal.**

- Paper ran on `peaceful`, where players heal, and nobody died there. Atoll has no
  such setting: its players died and came back. Its bots also moved 11 to 28 % more often.
- Atoll sent more packets for the same scene, because Paper sends the movement of other
  players less often. The records name kinds of packets only for Paper and Velocity,
  so the size of this effect is not measured.
- The servers behind Velocity corrected 0.6 % and 0.8 % of the positions their bots reported,
  Atoll none.
- Compression levels, difficulty and heaps differ, see [Settings that differ](#settings-that-differ).

**Packets the bots could not read.** Between 25.8 and 30.2 % of the packets from Paper
and Velocity did not decode. [A separate run](benchmarks/kinds.jsonl) with 20 bots
names them:

| Kind | Paper | Velocity |
|---|---:|---:|
| `move_entity_pos` | 52.7 % | 60.5 % |
| `move_entity_pos_rot` | 45.2 % | 36.9 % |
| `entity_position_sync` | 2.0 % | 2.1 % |
| `system_chat` | — | 0.5 % |
| All unread, of all packets | 28.5 % | 31.2 % |

These are the movement of other players and chat lines. A bot does not react to them: it moves, attacks and
switches by its own plan, and the table above shows that it did so on both sides. The unread
packets are in the packet and byte counts. The tool accepts the comparison because of that run (`--kinds-from`). The
kinds with 100 bots were not recorded.

**Java's warm-up changes the result.** Java compiles its code while it runs:

| Warm-up before the window | Bots | Paper, CPU ms per player-second | Velocity with two Paper servers |
|---|---:|---:|---:|
| 15 seconds ([kinds](benchmarks/kinds.jsonl)) | 20 | 14.19 | 25.84 |
| 90 seconds ([compare](benchmarks/compare.jsonl)) | 20 | 7.57 | 14.79 |
| 90 seconds, on servers that had already run for about 2.5 minutes ([compare](benchmarks/compare.jsonl)) | 100 | 15.19 | 21.34 |

With 20 bots, Paper and Velocity needed nearly twice the CPU after 15 seconds of warm-up as after 90. The
comparison gave Java 90 seconds, so a longer warm-up can lower its numbers further.

**Machine.** The one described in [Benchmarks per distro](benchmarks.md#results). The
measured processes had CPUs 0 to 7, the bots 8 to 15. The records are in
[compare.jsonl](benchmarks/compare.jsonl), for Atoll at `2026-12-26-comparison`. The command is in the
[table of all runs](benchmarks.md#every-run).

## The same network on two CPU threads

**A lobby, an arena and the proxy shared one processor core with two threads. Atoll
kept 20 ticks per second with 200 bots. Velocity with two Paper servers kept them
with 100 bots, was too slow with 150 and almost stood still with 200.**

| Setup | Bots | Rounds | CPU threads used | CPU ms per player-second | Memory MiB | Ticks per second, slowest server |
|---|---:|---:|---:|---:|---:|---:|
| `atoll-proxy` | 100 | 3 | 0.59–0.71 | 5.9–7.1 | 572–591 | 20.0 |
| `velocity`, 2 GB heaps | 100 | 3 | 1.40–1.51 | 14.0–15.1 | 5,708–5,715 | 19.9–20.0 |
| `velocity`, 1 GB heaps | 100 | 1 | 1.53 | 15.3 | 3,592 | 20.0 |
| `atoll-proxy` | 150 | 2 | 0.95–1.10 | 6.3–7.3 | 706–715 | 20.0 |
| `velocity`, 2 GB heaps | 150 | 2 | 1.99 | too slow | 5,753–5,761 | 13.6 and 18.3 |
| `atoll-proxy` | 200 | 3 | 1.35–1.47 | 6.8–7.3 | 825–836 | 20.0 |
| `velocity`, 2 GB heaps | 200 | 3 | 2.00 | too slow | 5,784–5,820 | 0.2, 0.3 and 0.5 |
| `velocity`, 1 GB heaps | 200 | 1 | 2.00 | too slow | 3,654 | 0.1 |

Measured on 30 and 31 December 2026 on [the same desktop](benchmarks.md#results). The
servers had CPUs 0 and 1, the bots 8 to 15. Bots, worlds, versions and Java options are
those of the comparison above. Atoll is `1bcd4ed24`. The heap is the one of each Paper server;
Velocity had 512 MB. All records, also the refused ones, are in
[two-threads.jsonl](benchmarks/two-threads.jsonl).

- **Too slow** means that a server fell below 19.5 ticks per second. The tool refuses such a
  round: a slow server does less work, so its CPU time cannot be compared. With 200 bots
  up to 250 server switches failed, and up to 7 bots lost their connection.
- **Atoll was close to its own limit with 200 bots.** Its slowest server finished 95 % of its
  ticks within 36.6 ms and 99 % within 45.1 ms, and a tick has 50 ms. Eight of about
  7,200 ticks came too late. More than 200 bots were not tried.
- **Memory.** Paper also carried 100 bots with half the heap. Less was not tried.
- **What was not equal** is the same as above: Paper ran on `peaceful`, and only Atoll's
  players died and came back. Atoll's bots moved 11 to 14 % more often. In the rounds that Paper
  passed, the bots could not read about 25 % of its packets. Velocity compresses more heavily,
  which costs CPU time.
- **A rented server is slower.** These are two fast desktop threads. On a small VPS both sides
  reach their limits earlier.

## Method

**Harness.** `atoll-bench` (`crates/atoll-testkit/src/bin/atoll-bench/`) starts
the processes under test as separate OS processes, connects the testkit's bots
and measures each process from the outside. The bots run in the driver process
on four Tokio workers. On Linux, `--server-cpus` and `--bot-cpus` keep both on
[separate CPUs](benchmarks.md#separate-cpus).

**Scenarios.**

| Scenario | Processes | Bots connect to |
|---|---|---|
| `atoll` | one `atoll-server` | the server, offline mode |
| `atoll-proxy` | `atoll-proxy` plus two `atoll-server` replicas, `lobby` and `arena`, with modern forwarding | the proxy, offline mode, client compression threshold 256 |
| `paper` | Paper 26.4.1 | the server, offline mode |
| `velocity` | Velocity in front of two Paper servers, `lobby` and `arena`, with modern forwarding | Velocity, offline mode, client compression threshold 256 |
| `velocity-fast` | The same with Velocity at compression level 1 | An extra row, not part of the main comparison (not measured) |

All Atoll and Paper servers in a comparison use the vanilla superflat preset,
view distance 4, simulation distance 4, offline mode and loopback only. The bots
ask for view distance 4. The
[settings that differ](#settings-that-differ) are listed below.
`--view-distance` sets another value for the servers and the bots of both sides.
Every table of the comparison names the value in its caption. Four chunks leave
out most of the terrain cost: a player at 10 chunks holds 441 chunks instead of
81, with the memory, the chunk packets and the ticking area that go with it.
Bots stay inside their arenas, so the terrain they see is generated during
the joins and the warm-up, before the window. The proxy scenario uses the same flat terrain on both
replicas, because the void lobby and arena distros kick walking bots for
floating.

**Load mix** (all configurable, defaults shown):

- Roles: walk 30 %, sprint 15 %, jump 15 %, fight 30 %, idle 10 %, spread
  evenly over the bot indices (`--mix`).
- Every bot runs a 50 ms client tick and sends the client tick-end packet each
  tick, as the pinned client does. Moving bots send position and rotation each
  tick at walking (0.216 blocks per tick) or sprinting (0.281) speed; standing
  bots repeat their position once a second. Sprinters send the sprint command
  and player input; jumpers follow the vanilla jump arc.
- Arenas of 8 bots (`--arena-size`) on a grid 24 blocks apart around the world
  origin (`--arena-spacing`). Fighters circle the arena middle at 1.5 blocks and
  swing and attack an arena-mate about 1.7 times a second. Dead bots respawn at
  once. Idle bots look around every few seconds.
- Chat: one message per bot every 30 s on average (`--chat-every`).
- Switching (proxy scenario): fighters move to the `arena` replica after
  joining; every bot runs `/server <other>` every 60 s on average
  (`--switch-every`) and waits for the new world.

**Measurements**, per process, over the window between two snapshots taken
after the joins and the warm-up:

- CPU: user and system seconds from `ps -o utime,stime` on macOS and from
  `/proc/<pid>/stat` on Linux. CPU ms per
  player-second is (Δuser + Δsys) / Σ(connected bots, sampled every second).
  `cores` is the CPU time divided by the window length.
- Memory: resident set size at the end of the window. For Paper and Velocity
  this is mostly the heap chosen for them: `-Xms` equals `-Xmx`, and
  `AlwaysPreTouch` touches all of it at the start.
- Ticks (Atoll): p50, p95 and p99 of the whole tick from the
  `atoll_tick_work_seconds` histogram (64 geometric buckets in 20 % steps from
  20 µs, linear interpolation inside a bucket). Paper: `/mspt` over RCON (mean,
  min and max over the last 5 s, 10 s and 1 min).
- Traffic and work counters: the proxy's per-side byte and packet counters and
  the process-wide `atoll_wire_*` counters (packets framed, socket writes,
  packets compressed and decompressed, bytes into zlib, bytes out of inflate,
  cipher bytes). For direct runs the bots are the far end of every connection,
  so their read counters are the server's packets and bytes out.
- Processes write their counters to the file named by `ATOLL_STATS_FILE`
  twice a second (`crates/atoll-proxy/src/main.rs`,
  `crates/atoll-server/src/lib.rs`), with the time of writing. Counters are
  divided by the time between two files. Nothing is written without the variable.

## Paper comparison

**Versions and settings.** Paper 26.4.1 build 80 (ALPHA channel, from
PaperMC's download API, SHA-256 verified), Velocity 4.4.1, Eclipse Temurin 25.0.5.1+2 for Linux
x86_64. Default Paper configuration with these
`server.properties` changes for a fair, local run: `server-ip=127.0.0.1`,
`online-mode=false`, `enforce-secure-profile=false` (unsigned bot chat),
`white-list=false` (Paper 26.4.1 defaults to an empty whitelist),
`level-type=minecraft:flat`, `generate-structures=false`, `spawn-protection=0`,
`view-distance=4`, `simulation-distance=4`, `max-players=500`,
`network-compression-threshold=256` (`-1` behind Velocity), `difficulty=peaceful`,
`enable-rcon=true`.
The bundled spark profiler stayed on, as shipped. JVM: Aikar's G1 flags with
`-Xms2G -Xmx2G` for each Paper server and `-Xms512M -Xmx512M` for Velocity (`java_flags` in `crates/atoll-testkit/src/bin/atoll-bench/main.rs`).
Paper's player tracking range is 128 blocks (`entities.tracking-range.player` in `paper-world-defaults.yml`); whether the view distance caps it was not checked.
Atoll used the same terrain preset (vanilla `minecraft:flat`), distances,
threshold and bot load.

The repository includes [converted game data](../../vendor/pumpkin/assets/NOTICE.md).
The server JARs are separate downloads. To repeat the comparison,
look for build 80 at
`https://fill.papermc.io/v3/projects/paper/versions/26.4.1/builds`,
check its SHA-256, install the Temurin release listed above and write the
properties. If you accept the Minecraft EULA, set `eula=true`. Start Paper
once to fetch the Mojang server JAR and generate the world. Pass the JDK and the
directory with `--java` and `--paper-dir`, and the RCON password in a file with
`--rcon-password-file`.

Every scenario warms up for 90 seconds and is measured for 60, so the tick rates of
Atoll and Paper cover the same minute. `--steps` adds the 100-bot step to the running
servers, so Java code is warm for longer.

### Settings that differ

Each side runs the way its own documentation recommends for a proxy on the same
host. The driver sets these values in its copy of the prepared directory, so they
do not depend on what was prepared.

| Setting | Atoll | Paper and Velocity |
|---|---|---|
| Server to client, without a proxy | Compressed from 256 bytes at zlib level 4, the engine's default | Compressed from 256 bytes at Paper's default level |
| Server to proxy | Uncompressed: the server offers no compression to forwarded logins | Uncompressed: `network-compression-threshold=-1` |
| Proxy to client | Compressed from 256 bytes at zlib level 1, which is fixed | Compressed from 256 bytes at Velocity's default level (`compression-level = -1`, zlib's 6) |
| Difficulty | Normal, because there is no setting. The spawner runs and mobs can appear | `peaceful`, so no hostile mobs |
| World | Generated at the start of every session and saved | The same, from a copy without a world |
| Memory | Grows with use | A fixed heap, touched at the start: the memory column mostly shows the heap that was chosen |

A higher level costs Velocity more CPU and sends fewer bytes, so compare the
bytes per player-second next to the CPU. `velocity-fast` runs Velocity at level 1
to show how much of the difference is the level. It is a separate row, because
nobody runs Velocity that way by default.

The driver expects fixed ports above its `--port-base`: 21 for the direct Paper
server, 23 and 25 for the servers `lobby` and `arena` under
`--paper-proxied-dir`, each with RCON on the next port, and 27 for Velocity in
`--velocity-dir`. Turn off the connection throttle in `bukkit.yml` and the login
and command rate limits in `velocity.toml`, because all bots come from one
address. The two servers behind Velocity mirror the `atoll-proxy` scenario, so
both proxies carry the same switches.

## Analysis from the laptop

The hot spots below come from an earlier build on another machine: an Apple M1 with
macOS, while other programs were compiling. Its timings and its comparison with Paper are gone
from this page, because the runs above replace them. The profiles still explain
why the changes under [Implementation status](#implementation-status) were made.

### What was checked on the laptop

- *The proxy decompresses every backend packet and compresses it again.* Not
  in that build. Pumpkin skips its compression offer for forwarded logins
  (`vendor/pumpkin/crates/pumpkin-core/src/net/java/login/known_packs.rs`,
  `login_start.rs`), so the backend link is uncompressed and the proxy never
  inflates (counter 0). The proxy compresses every client-bound packet of at
  least 256 bytes at the fast level. The server's precompressed lobby chunks
  (`vendor/pumpkin/crates/pumpkin-core/src/net/chunk_sender/static_chunks.rs`)
  therefore never reach a proxied player: the proxy deflates the same chunk
  again for every player, and loopback traffic is 2.5 times the client traffic.
- *The proxy writes each packet to its socket separately.* Confirmed: one
  `write_all` per packet (`crates/atoll-wire/src/frame.rs`, `FrameWriter::write`)
  with `TCP_NODELAY`, 1.00 socket writes per delivered packet. Pumpkin itself
  queues packets into a `BufWriter` and flushes once per tick per player
  (`vendor/pumpkin/crates/pumpkin-core/src/net/java/outgoing.rs`).
- *Thin LTO and the system allocator.* Confirmed: `[profile.release]` sets only
  `lto = "thin"`, and no crate sets a global allocator.
- *No entity activation ranges.* Confirmed: `vendor/pumpkin` has no activation
  range logic. Entities tick everywhere inside the simulation distance, and
  tracking uses the vanilla per-type ranges (`tracking_range` in
  `vendor/pumpkin/crates/pumpkin-core/src/world/entity_tracker.rs`). Activation
  ranges skip ticks of distant entities, mostly mobs; they would not reduce the
  tracking cost in these runs, where every player sees every other player.

### Top ten hot spots on the laptop

Before those changes. From `sample` profiles at 100 bots (`--profile`, 25 s). `sample` records every
thread at each tick, so shares are of the samples in which the thread was not
blocked (condition-variable, mutex, semaphore and kqueue waits left out), and
they are inclusive, so they overlap. Proxy: 27,928 such samples; direct server:
9,228; proxied lobby: 6,579.

| # | Where | Evidence |
|---|---|---|
| 1 | Proxy: one `sendto` per delivered packet. `FrameWriter::write` in `crates/atoll-wire/src/frame.rs`, called through `Output::write` and `Peer::send` (`crates/atoll-proxy/src/transport.rs`) from `Play::relay` (`crates/atoll-proxy/src/session.rs`) | 55 % of proxy CPU samples in `__sendto`, all under `Peer::send`; 1.00 socket writes per packet; 74 % system time |
| 2 | Proxy: framing work per packet. `FrameWriter::write` frames each packet with Pumpkin's `TCPNetworkEncoder::frame_packet` into a reused buffer; each packet travels from the reader as its own `Vec` | 5.2 % self time in the inlined write future |
| 3 | Proxy: a `spawn_blocking` handoff for every frame of at least 256 bytes. `worker` in `crates/atoll-wire/src/frame.rs` | blocking-pool threads spent 17,903 samples blocked on the pool's shared mutex (13,433 re-locking it after a wake-up), runtime workers 1,177 samples blocked in `spawn_blocking`; 4 % of CPU samples spin in `pthread_mutex_lock` |
| 4 | Proxy: one channel handoff and task wake-up per inbound frame. `Peer::start` (`mpsc::channel(1)`) in `crates/atoll-proxy/src/transport.rs` | 7.6 % in the reader task, 2 % in channel semaphores |
| 5 | Proxy: per-player deflate of chunk data the server could compress once. `FrameWriter::write` and the uncompressed backend link | 6.5 % in zlib (`deflate_quick`, plus a deflate state reset per packet); 3.8 to 4.3 MB/s into zlib at 100 players |
| 6 | Server: entity tracking. `vendor/pumpkin/crates/pumpkin-core/src/world/entity_tracker.rs` | 25.5 % of server CPU samples (20.5 % in the proxied lobby); tick p50 18–24 ms with 100 players in view |
| 7 | Server: the per-player outgoing writer. `write_queued_frames` in `vendor/pumpkin/crates/pumpkin-core/src/net/java/outgoing.rs`, `outgoing_transform` in `vendor/pumpkin/crates/pumpkin-core/src/net/java/mod.rs` | 20.7 % and 8.5 %; `memmove` 14.3 % of all server CPU samples; `PacketSentEvent` handler checks 2.9 % |
| 8 | Server: movement packets. `handle_position` in `vendor/pumpkin/crates/pumpkin-core/src/net/java/play/player_position.rs` | 21.6 % of server CPU samples; one packet per moving player per tick |
| 9 | Server: natural spawning in a world without mobs to spawn. `vendor/pumpkin/crates/pumpkin-core/src/world/natural_spawner.rs` | 4.0 % direct, 12.7 % in the proxied lobby |
| 10 | Server: allocation and registry lookups. System allocator, `Item::from_registry_key` | `malloc` and `free` 6.9 %; registry lookup 2.4 % in the lobby |

## Implementation status

The following changes came after the laptop run. They have deterministic
work-count and protocol tests. The laptop analysis above describes the build before
them. How much CPU each change saved was not measured, because the two machines differ.

| Priority | Implementation | Verification |
|---|---|---|
| 1 | The play relay writes each ready group in order, flushing at a 64 KiB target. Control packets end the group. | [Wire test](../../crates/atoll-wire/tests/relay.rs) checks 1,024 small encrypted frames in 16 writer calls. These counts describe the fixture, independent of OS packet coalescing. |
| 2 | Each connection reuses its framing buffer. The reader sends up to 64 frames per channel handoff and preserves a partial next read while the previous group is consumed. | [Transport test](../../crates/atoll-proxy/src/transport.rs) splits a length prefix between bursts. [Writer tests](../../crates/atoll-wire/src/frame.rs) exercise a blocked socket. |
| 3 | Compression and inflation run inline through 64 KiB of input and declared output. Larger zlib operations and cipher work over 4 KiB use the bounded worker pool. | [Round trips](../../crates/atoll-wire/src/frame.rs) cover threshold changes, framing limits and continuous encryption. |
| 4 | An opt-in [backend compression request](../../crates/atoll-proxy/README.md#backend-compression) enables the server's shared chunk frames. The proxy preserves validated zlib bodies and caches repeated chunks. | [Wire test](../../crates/atoll-wire/tests/relay.rs) checks byte-identical delivery, zero additional compressions and one inflation for four identical chunks. The first occurrence still requires full validation. |
| 5 | Each world indexes player views in 128-block cells. A moving target checks nearby viewers and old pairings outside those cells. A stationary target checks changed viewers only. The exact distance test still uses the type and passenger ranges, client view distance, watched chunks, spectator visibility and chunk delivery. Mob simulation cadence stays unchanged. | The [tracking test](../../crates/atoll-pumpkin/src/tracking_tests.rs) checks zero candidate pairs in a static scene, two after moving one item near two of three viewers, range crossings within a chunk, teleports, despawn and spectators. |
| 6 | Java broadcasts check for packet observers once per contiguous host audience. The common writer path moves a whole queue into framing, reuses up to 64 KiB of frame storage and preserves compression, flush and plugin ordering. Individual sends still check their own observers. | [Proxy](../../crates/atoll-testkit/tests/all/proxy.rs) and [arena](../../crates/atoll-testkit/tests/all/arena.rs) exercise live Java packet delivery. |
| 7 | The natural spawn census skips worlds with spawning disabled by capability or game rule, empty worlds and worlds containing only spectators. The old cap is cleared and rebuilt when spawning resumes. | [Subsystem tests](../../crates/atoll-pumpkin/src/capabilities.rs) check the census counter and cap across rule and spectator changes. |

### What the new run says about them

All numbers are from `atoll-proxy` with 100 bots in [compare.jsonl](benchmarks/compare.jsonl).

| Work | On the laptop, before | Now |
|---|---|---|
| Proxy: socket writes per delivered packet | 1.00 | 0.06 |
| Proxy: share of system time in its CPU | 73 to 74 % | 55 % |
| Proxy: bytes from the servers for each byte to a client | about 2.5 | 2.4 |

The last row did not move, because this scenario runs without the opt-in backend compression.

## CPU work that is left

In [a whole network](benchmarks.md#the-network) the largest part is `control`, the process with the proxy and
the control plane: 0.29 of 0.60 CPU threads with 100 bots and 1.47 of 2.65 with 400. How much of that
is the proxy is not known, because both share the process.

1. **Compressed frames from the servers.** Measure the proxied scenario with backend
   compression on. Proof: `atoll_proxy_backend_bytes_in_total` and
   `atoll_wire_compress_in_bytes_total` per player-second.
2. **A new profile.** The order of the hot spots above is out of date. Record one on the quiet
   machine with `--profile` before choosing the next change.
3. **Split `control`.** Find out with a profile how its CPU and memory divide between the proxy and the
   control plane.
4. **Release build settings.** The release profile uses `lto = "thin"` and the system
   allocator. `lto = "fat"`, `codegen-units = 1` and mimalloc are not measured. Proof: CPU per player-second at unchanged work counters.

## Not measured

- The spread of the comparison between rounds, and Java after a longer warm-up.
- The least heap that Paper and Velocity need for this load.
- `velocity-fast`, and view distances above 4.
- Atoll against the unmodified engine ([RT-042](../requirements/runtime.md#measurements-and-provisional-budgets)).
- Repeated runs of 30 minutes per profile, with cold and warm starts. Only [a whole network](benchmarks.md#thirty-minutes) ran that long
  ([RT-041](../requirements/runtime.md#measurements-and-provisional-budgets)).
- Server-side socket writes and compressions: Pumpkin has no such counters. The
  bots' read counters stand in for them in direct runs.
