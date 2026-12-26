# Performance: CPU under play-like load

This page records where Atoll spends CPU while bots play, how that compared
with Paper under the same load, and which CPU work should come next.

**The timings on this page are superseded.** They come from one provisional run
on a shared development machine while other agents were compiling, before the
changes under [Implementation status](#implementation-status). New memory, CPU
and tick numbers per distro follow in [Benchmarks per distro](benchmarks.md)
after a run on a quiet machine. The analysis of the counters (packets,
compressions, socket writes) still explains the design, for the build it was
made with. They varied between the two rounds too.

## Reference run

One command builds the shipped release binaries and the bot driver, then runs
every scenario interleaved and repeated:

```sh
cargo xtask bench --scenarios atoll,paper,atoll-proxy --bots 20,100 --repeat 3 \
  --warmup 180 --duration 60 \
  --java <temurin-25>/Contents/Home/bin/java --paper-dir <paper>/server-direct
```

Without `--java` and `--paper-dir`, use `--scenarios atoll,atoll-proxy`. The
driver writes `target/atoll-bench/results.jsonl` (one JSON record per run) and
`target/atoll-bench/summary.md` (median and min–max per scenario, bot count and
process). Add `--profile` for a separate run that also profiles every process,
with `sample` on macOS or `perf` on Linux where it is installed and works without
root. `atoll-bench --help` lists the load options.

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
| `velocity` | Velocity in front of two Paper servers, `lobby` and `arena`, with modern forwarding | Velocity, offline mode, client compression threshold 256 (not yet measured) |
| `velocity-fast` | The same with Velocity at compression level 1 | An extra row, not part of the main comparison (not yet measured) |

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
- Ticks (Atoll): p50, p95 and p99 of the whole tick from the new
  `atoll_tick_work_seconds` histogram (64 geometric buckets in 20 % steps from
  20 µs, linear interpolation inside a bucket). Paper: `/mspt` over RCON (mean,
  min and max over the last 5 s, 10 s and 1 min).
- Traffic and work counters: the proxy's per-side byte and packet counters and
  the new process-wide `atoll_wire_*` counters (packets framed, socket writes,
  packets compressed and decompressed, bytes into zlib, bytes out of inflate,
  cipher bytes). For direct runs the bots are the far end of every connection,
  so their read counters are the server's packets and bytes out.
- Processes write their counters to the file named by `ATOLL_STATS_FILE`
  twice a second (`crates/atoll-proxy/src/main.rs`,
  `crates/atoll-server/src/lib.rs`), with the time of writing. Counters are
  divided by the time between two files. Nothing is written without the variable.

**Hardware.** Apple M1 (4 performance and 4 efficiency cores), 16 GB RAM,
macOS. The scheduler can move a process between core types, which changes CPU
time per unit of work; the spread over repeated, interleaved runs shows it.

## Results (provisional, superseded)

Kept as the reference for the analysis below. Do not quote these timings, see
[Benchmarks per distro](benchmarks.md#results).

Two interleaved rounds per scenario and bot count, 30 s warm-up after the joins,
30 s window, the default mix. CPU cells give the median and, in brackets, the
range of the two runs; the other cells give the range. CPU is user plus system
time of that process. Other
agents compiled during both rounds, and a debug build of this branch overlapped
round 2, so timings, and tick times most of all, are on the high side.

| Scenario | Bots | Process | CPU ms per player-second | RSS MiB | Tick p50 / p95 / p99 ms |
|---|---|---|---|---|---|
| atoll | 20 | server | 4.5 (3.2–5.8) | 50–118 | 1.5–4.5 / 2.1–8.1 / 2.3–13.6 |
| atoll | 100 | server | 9.0 (7.3–10.7) | 95–100 | 18–24 / 37–56 / 50–73 |
| paper | 20 | server | 11.7 (6.8–16.7) | 614–1,774 | `/mspt` 5 s mean 1.7–6.1 |
| paper | 100 | server | 16.9 (16.2–17.7) | 1,354–1,432 | `/mspt` 5 s mean 16.4–41.8 |
| atoll-proxy | 20 | proxy | 5.6 (5.5–5.8) | 20–30 | — |
| atoll-proxy | 20 | lobby | 3.2 (2.4–4.0) | 62–109 | 1.4–3.5 / 2.2–7.8 / 2.7–13.0 |
| atoll-proxy | 20 | arena | 3.0 (2.3–3.8) | 61–96 | 1.3–3.5 / 2.1–9.0 / 2.7–13.0 |
| atoll-proxy | 100 | proxy | 14.5 (13.5–15.4) | 69–70 | — |
| atoll-proxy | 100 | lobby | 4.1 (3.8–4.4) | 193–197 | 13–17 / 23–29 / 29–39 |
| atoll-proxy | 100 | arena | 3.0 (3.0–3.0) | 147–148 | 9.3–9.8 / 17–19 / 23–27 |
| atoll-proxy | 20 | all three | 11.9 (10.5–13.3) | | |
| atoll-proxy | 100 | all three | 21.5 (20.3–22.8) | | |

Missed tick deadlines in the 600-tick window: atoll at 100 bots 7 and 74, the
proxy lobby 0 and 3, everything else 0. Paper reported 19.7 TPS in round 1 and
8.3 TPS in round 2 at 100 bots (its 1-minute `/mspt` maximum was 3,244 ms):
round 2 overlapped a debug build, so treat the round-2 Paper tick times as
overload, not as Paper's steady state. At 8.3 TPS Paper ran fewer ticks, so its
round-2 CPU per player-second understates its cost at 20 TPS.

**Work counters per player-second** (same runs):

| Scenario | Bots | Packets to each bot | Bytes to each bot | Packets from each bot |
|---|---|---|---|---|
| atoll | 20 | 868–920 | 11.2–11.7 KB | 34 |
| atoll | 100 | 2,744–3,196 | 30–36 KB | 35–36 |
| paper | 20 | 609–631 | 17.1–17.3 KB | 35 |
| paper | 100 | 2,242–2,620 | 75–79 KB | 35–36 |
| atoll-proxy | 100 | 1,552–1,753 | 21–24 KB | 36 |

Proxy, 100 bots, per run: 4.76 and 5.36 million packets framed, socket writes
per delivered packet **1.00**, compressions per delivered packet 0.0033,
114–129 MB into zlib in 30 s (chunk data after `/server` switches),
**0** decompressions, 0 encrypted bytes (offline mode). Backend bytes in were
54–61 KB per player-second against 21–24 KB to clients. System time was 73 to
74 % of the proxy's CPU. The proxy spends about 8.5 µs of CPU per delivered
packet.

### What the checks from the brief found

- *The proxy decompresses every backend packet and compresses it again.* Not
  in this build. Pumpkin skips its compression offer for forwarded logins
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

## Top ten hotspots

From `sample` profiles at 100 bots (`--profile`, 25 s). `sample` records every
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

The following changes came after the reference run. They have deterministic
work-count and protocol tests. The tables above still describe the earlier
build, and no new CPU or latency figures are claimed.

| Priority | Implementation | Verification |
|---|---|---|
| 1 | The play relay writes each ready group in order, flushing at a 64 KiB target. Control packets end the group. | [Wire test](../../crates/atoll-wire/tests/relay.rs) checks 1,024 small encrypted frames in 16 writer calls. These counts describe the fixture, independent of OS packet coalescing. |
| 2 | Each connection reuses its framing buffer. The reader sends up to 64 frames per channel handoff and preserves a partial next read while the previous group is consumed. | [Transport test](../../crates/atoll-proxy/src/transport.rs) splits a length prefix between bursts. [Writer tests](../../crates/atoll-wire/src/frame.rs) exercise a blocked socket. |
| 3 | Compression and inflation run inline through 64 KiB of input and declared output. Larger zlib operations and cipher work over 4 KiB use the bounded worker pool. | [Round trips](../../crates/atoll-wire/src/frame.rs) cover threshold changes, framing limits and continuous encryption. |
| 4 | An opt-in [backend compression request](../../crates/atoll-proxy/README.md#backend-compression) enables the server's shared chunk frames. The proxy preserves validated zlib bodies and caches repeated chunks. | [Wire test](../../crates/atoll-wire/tests/relay.rs) checks byte-identical delivery, zero additional compressions and one inflation for four identical chunks. The first occurrence still requires full validation. |
| 5 | Each world indexes player views in 128-block cells. A moving target checks nearby viewers and old pairings outside those cells. A stationary target checks changed viewers only. The exact distance test still uses the type and passenger ranges, client view distance, watched chunks, spectator visibility and chunk delivery. Mob simulation cadence stays unchanged. | The [tracking test](../../crates/atoll-pumpkin/src/tracking_tests.rs) checks zero candidate pairs in a static scene, two after moving one item near two of three viewers, range crossings within a chunk, teleports, despawn and spectators. |
| 6 | Java broadcasts check for packet observers once per contiguous host audience. The common writer path moves a whole queue into framing, reuses up to 64 KiB of frame storage and preserves compression, flush and plugin ordering. Individual sends still check their own observers. | [Proxy](../../crates/atoll-testkit/tests/all/proxy.rs) and [arena](../../crates/atoll-testkit/tests/all/arena.rs) exercise live Java packet delivery. |
| 7 | The natural spawn census skips worlds with spawning disabled by capability or game rule, empty worlds and worlds containing only spectators. The old cap is cleared and rebuilt when spawning resumes. | [Subsystem tests](../../crates/atoll-pumpkin/src/capabilities.rs) check the census counter and cap across rule and spectator changes. |

## Ranked CPU improvements

Each item names the counter that proves it. Measure before and after with the
same `atoll-bench` arguments and compare medians with their ranges.

1. **Batch proxy writes.** Encode every frame that is ready for a client into
   one buffer and write once per relay wake-up, or once per backend flush.
   Expected: socket writes per delivered packet from 1.00 to below 0.1, most of
   the 74 % system time gone; an estimated halving of proxy CPU per
   player-second.
   Proof: `atoll_wire_socket_writes_total` divided by
   `atoll_proxy_client_packets_out_total`, and the proxy's system CPU.
2. **Less work per packet in the relay**: build frames in a buffer reused per
   connection, and relay inbound frames in batches instead of one channel
   handoff each. Expected: lower CPU per delivered packet. Proof: proxy CPU divided by
   `atoll_proxy_client_packets_out_total` (8.5 µs today).
3. **Compress and inflate inline below a size bound** (for example 64 KiB) and
   keep `spawn_blocking` for large frames only. Expected: no pool-mutex
   contention, fewer thread handoffs. Proof: `atoll_wire_compressions_total`
   unchanged while proxy CPU per compression falls.
4. **Pass compressed frames through.** Let backends compress for the proxy at
   the client threshold and forward frames the proxy does not inspect without
   inflating and deflating them. Expected: zlib input at the proxy close to zero
   for chunk data, the server's static chunk cache reused for proxied players,
   loopback bytes 2.5 times lower. Proof: `atoll_wire_compress_in_bytes_total`
   per player-second near zero, `atoll_wire_decompressions_total` still zero,
   `atoll_proxy_backend_bytes_in_total` per player-second.
5. **Entity tracking with activation and tracking ranges** in the engine: update
   views only for moved entities, with a spatial grid. Expected: tick p50 at 100
   visible players well below 18 ms. Proof: `atoll_tick_work_seconds` p50 and p95.
6. **Leaner outgoing path in the engine**: fewer per-packet copies, one
   `PacketSentEvent` handler check per batch. Expected: lower server CPU per
   packet. Proof: server CPU divided by the packets the bots read.
7. **Skip natural spawning when nothing can spawn** (no mob capability, or no
   eligible categories). Expected: up to 12.7 % of a lobby's CPU samples. Proof: tick
   p50 and the spawner's profile share.
8. **Release build settings**: try mimalloc, `lto = "fat"` and
   `codegen-units = 1`. Expected: a few percent. Proof: CPU per player-second at
   unchanged work counters.

## Paper comparison

**Versions and settings.** Paper 26.4.1 build 80 (ALPHA channel, from
PaperMC's download API, SHA-256 verified), Eclipse Temurin 25.0.5.1+2 for macOS
aarch64 (SHA-256 verified), default Paper configuration with these
`server.properties` changes for a fair, local run: `server-ip=127.0.0.1`,
`online-mode=false`, `enforce-secure-profile=false` (unsigned bot chat),
`white-list=false` (Paper 26.4.1 defaults to an empty whitelist),
`level-type=minecraft:flat`, `generate-structures=false`, `spawn-protection=0`,
`view-distance=4`, `simulation-distance=4`, `max-players=500`,
`network-compression-threshold=256` (`-1` behind Velocity), `difficulty=peaceful`,
`enable-rcon=true`.
The bundled spark profiler stayed on, as shipped. JVM: Aikar's G1 flags with
`-Xms2G -Xmx2G` (`java_flags` in `crates/atoll-testkit/src/bin/atoll-bench/main.rs`).
Paper's player tracking range is 128 blocks (`entities.tracking-range.player` in `paper-world-defaults.yml`); whether the view distance caps it was not checked.
Atoll used the same terrain preset (vanilla `minecraft:flat`), distances,
threshold and bot load. One difference in this run: Atoll has no difficulty setting
and ran at Pumpkin's default, normal, where Paper ran peaceful; Atoll's natural
spawner was 4.0 % of its server CPU samples.

Nothing Paper or Mojang ships is in the repository. To prepare a directory:
download the newest build listed at
`https://fill.papermc.io/v3/projects/paper/versions/26.4.1/builds`,
check its SHA-256, install the Temurin release that Paper's version record asks
for, write the properties above and `eula=true`, and start Paper once so that it
fetches the Mojang server jar and generates the world. Pass the JDK and the
directory with `--java` and `--paper-dir`, and the RCON password in a file with
`--rcon-password-file`.

**The next comparison** uses a warm-up of 90 seconds and a window of 60 seconds
for every scenario, so the tick rates of Atoll and Paper cover the same minute. It
runs `atoll` against `paper`, and `atoll-proxy` against
`velocity`, on the machine described in
[Benchmarks per distro](benchmarks.md#results), with Paper 26.4.1 build 80,
Velocity 4.4.1 build 1 and Temurin 25.0.5.1+2 for Linux x86_64. Every round uses
the same heaps: `-Xms2G -Xmx2G` for each Paper server (`--paper-heap 2G`) and
`-Xms512M -Xmx512M` for Velocity. `--steps` adds the 100-bot step to the running
servers, so Java code is warm for longer. The command is in the
[table of all runs](benchmarks.md#every-run). Its results follow, under the caption
"View and simulation distance 4 on both sides. Terrain cost at larger distances
is not part of this comparison."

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

**Results.** See the tables above. At 100 players in one shared view, Paper
used 16.2 to 17.7 CPU ms per player-second and Atoll 7.3 to 10.7, about half.
At 20 players Paper used 6.8 to 16.7 and Atoll 3.2 to 5.8. Paper's wide range
at 20 players is not explained yet; JIT warm-up inside the 30 s warm-up and the
shared machine are the likely causes. Resident memory: Paper 0.6 to 1.8 GiB with
a 2 GiB heap (`-Xms2G -Xmx2G`, `AlwaysPreTouch`), Atoll 50 to 120 MiB.

Mean tick time, Atoll over the whole window and Paper from `/mspt` over the last
5 s: at 20 players Atoll 1.6 to 4.8 ms and Paper 1.7 to 6.1 ms; at 100 players
Atoll 20.0 to 26.5 ms and Paper 16.4 ms in round 1 (41.8 ms in the overloaded
round 2). So Atoll spends about half the CPU per player, but at 100 players in
one view its tick is no faster than Paper's, and it missed 7 and 74 deadlines.
Entity tracking (hotspot 6) is the first place to look. Pumpkin spreads the
tick over a Rayon pool, so its tick time and its CPU time are not directly
related.

**Warm-up and steady state.** These runs warmed up for 30 s only. Paper's
1-minute `/mspt` maximum (127 to 3,244 ms) shows JIT and GC warm-up still
inside the minute before the window. The reference run should use
`--warmup 180`, and report Paper's first minute separately.

**Cost model, cores per 1,000 players.** CPU ms per player-second equals cores
per 1,000 players. With 100 players per server process and everyone in view
(the worst case for both): Atoll servers about 7 to 11 cores, Paper about 16 to
18. With 20 players per process: Atoll 3 to 6, Paper 7 to 17. The Atoll proxy
adds 13.5 to 15.4 cores per 1,000 players at 1,550 to 1,750 packets per
player-second, more than its two backends together (6.7 to 7.3). In the
proxied scenario every process's CPU is divided by the seconds of all
connected players, so the rows add up to the total of 20.3 to 22.8. Velocity in front
of Paper is prepared (`--scenarios velocity`) but not yet measured. Before batching, the proxy consumed most of the CPU
in a proxied Atoll network. These figures are provisional and come from a
noisy machine.

## Not measured yet

- The control plane: in these topologies it is not on the player path, and in
  `atoll up` the proxy and the control plane share one process. Measure it with
  servers reporting through node agents.
- Velocity in front of Paper (second-priority comparison).
- The proxied scenario uses flat, generating worlds instead of the lobby and
  arena distros. [Benchmarks per distro](benchmarks.md) measures those directly.
- Server-side socket writes and compressions: Pumpkin has no such counters. The
  bots' read counters stand in for them in direct runs.
