# Server distros

A distro supplies versioned defaults for one `atoll-server` process. The default
binary includes all five profiles. Each specialized build accepts just the
profiles selected at build time. Additive features form a union, so build
specialized artifacts independently.

```sh
cargo build -p atoll-server
cargo build -p atoll-server --no-default-features --features lobby
cargo tree -p atoll-server --no-default-features --features lobby -e features -i pumpkin-core
atoll-server --distro lobby --data-dir instance
```

The last command reads `atoll.toml` if present. A named profile can boot without
that file. An explicit `--config` path must exist. Without a selected profile,
the existing configuration file and its `[server]` table are required. The
full binary keeps the original writable void-world defaults in that case.

## Profile version 1

Each cell describes the runtime default. **Off** means the implementation is
available but disabled. **Absent** means the corresponding specialized binary
omits the feature and rejects requests for it. In the full binary, absent cells
become off. An empty chunk is initialized air. No generation worker runs for
`empty` or `reject`.

| Policy or setting | Build gate | Lobby | Arena | Build | Survival | Dev | Change |
|---|---|---|---|---|---|---|---|
| Java, inventories, interactions, displays | Always | On | On | On | On | On | Restart |
| Default game mode | Always | Adventure | Survival | Creative | Survival | Creative | Restart |
| New world preset | Always | Void | Void | Flat | Flat | Flat | Restart |
| Storage provider | Writes need `world-write` | Read-only | Read-only | Writable | Writable | Writable | Restart |
| Missing chunks | Generate needs `worldgen` | Empty | Empty | Generate | Generate | Generate | Restart |
| World generation | `worldgen` | Absent | Absent | On | On | On | Restart |
| Chunk, entity and POI saving | `world-write` | Absent | Absent | On | On | On | Restart |
| Player data and advancement persistence | `world-write` | Absent | Absent | On | On | On | Restart |
| Daylight cycle | Always | Off | Off | Off | On | On | Restart |
| Weather cycle | Always | Off | Off | Off | On | On | Restart |
| Mob AI | `mob-ai` | Absent | Absent | Absent | On | On | Restart |
| Automatic mob spawning | `natural-spawning` | Absent | Absent | Absent | On | On | Restart |
| Redstone | `redstone` | Absent | Absent | Off | On | On | Restart |
| Scheduled, random and block entity ticks | `block-ticks` | Absent | Absent | Off | On | On | Restart |
| Flowing fluids | `fluids` | Absent | Absent | Off | On | On | Restart |
| Dynamic lighting | `dynamic-light` | Absent | Absent | On | On | On | Restart |
| Built-in commands and datapack functions | Always | Off | Off | On | On | On | Restart |
| View distance in chunks | Always | 6 | 6 | 10 | 8 | 6 | Restart |
| Simulation distance in chunks | Always | 3 | 4 | 4 | 6 | 4 | **Live** |
| Simulation / compute / generation / region I/O workers | Generation needs `worldgen` | 1 / 1 / 0 / 1 | 1 / 1 / 0 / 1 | 1 / 2 / 2 / 1 | 2 / 2 / 2 / 1 | 1 / 1 / 1 / 1 | Restart |
| Host pre-tick queue capacity | Always | 256 | 256 | 256 | 256 | 256 | Restart |
| Direct account authentication | Always | On | On | On | On | On | Restart |
| Advertised player limit | Always | 20 | 20 | 20 | 20 | 20 | Restart |
| Shutdown grace in seconds | Always | 0 | 0 | 0 | 0 | 0 | Restart |
| Seasonal chat randomization | Always | Allowed | Allowed | Allowed | Allowed | Allowed | Restart |
| Velocity forwarding | Always | Off | Off | Off | Off | Off | Restart |
| Native plugin loading and file watching | Never enabled by Atoll | Absent | Absent | Absent | Absent | Absent | Rebuild |
| Guest imports and ambient host access | No guest linker | Absent | Absent | Absent | Absent | Absent | Rebuild |

The static profiles use Pumpkin's uniform full-bright mode. Validating baked
light from published maps is future work. Automatic spawning controls natural,
special, world generation and spawner populations. Explicit summons and saved
mobs have separate lifecycles. Player movement, collision and projectiles stay
available with environmental updates disabled. The host command queue stays
available when game commands are disabled.

The [server features](../../crates/atoll-server/Cargo.toml) select the
[adapter features](../../crates/atoll-pumpkin/Cargo.toml). The static build
omits generation dispatch and its pools, the AI driver and goal registration,
automatic spawners, optional redstone and fluid behaviors, tick dispatch,
light propagation and the region write worker. It retains shared entity and
chunk types, generator metadata, collision, region readers and temporary
level initialization. Build includes the three optional environmental systems
so builders can enable them independently, subject to the dependencies below.
All Atoll artifacts omit Pumpkin's native loader and watcher dependencies.
Velocity forwarding replaces direct authentication when configured. The
listener, authentication policy, MOTD and data directory require a restart.
See [patches P012–P017](../../vendor/PATCHES.md).

## Select and override

```toml
[server]
distro = "lobby"
profile_version = 1
revision = 7
view_distance = 5
simulation_distance = 2
player_data = false

[server.storage]
source = "maps/published"
missing_chunks = "empty"

[server.workers]
compute = 2

[server.capabilities]
weather_cycle = true
```

`--distro` takes precedence over `server.distro`. The chosen profile supplies
defaults, then explicit TOML fields replace individual values, including in
nested tables. Finally `--data-dir` and `--port` win. Omit `profile_version`
to use this binary's version. Unknown server keys, unsupported profile versions
and conflicts fail before play. The [example](../../crates/atoll-server/atoll.example.toml)
lists the available keys. Listener addresses, file paths and credentials are
excluded from the settings report.

- View distance is 2–64. Simulation distance is 1–48, the maximum radius
  of the pinned [active-area lookup](../../vendor/pumpkin/crates/pumpkin-data/src/generated/chunk_view_lut.rs).
- Generation is controlled by `storage.missing_chunks`. Use a positive
  `workers.generation` with `generate`, and zero with `empty` or `reject`.
  Both non-generating policies refuse explicit generation. Other worker
  counts and queue capacity are positive.
- Read-only worlds disable both `capabilities.chunk_saving` and `player_data`.
  With no source they require `empty` and initialize a disposable void world.
  With a published source, reads fall back to that map and changes remain
  private. Persistent copy-on-write overlays require a source and a write-capable
  artifact. Conversion requires a separate writable copy with chunk saving
  enabled. See [storage and checkpoint rules](../../crates/atoll-server/README.md#world-storage).
- Redstone requires block ticks. Chunk saving requires dynamic lighting to
  keep uniform full-bright values out of persisted maps. A profile can enable
  only the capabilities compiled into the artifact. Game rules may further
  pause enabled systems.
- Managed deployments should include `server.distro` in the pinned TOML. The
  [node launcher](../../crates/atoll-node/src/monitor.rs) passes the configuration
  and listener overrides. The [runtime contract](../../crates/atoll-control/src/runtime.rs)
  supplies required capabilities and writability, without the manifest's profile
  name. The [server](../../crates/atoll-server/src/runtime.rs) checks those
  requirements before loading content or accepting players. It reports the
  enabled names to the node. Guest and pack activation requests fail closed.
  The control plane's [manifest allowlist](../../crates/atoll-control/src/manifest.rs)
  is still a separate pre-scheduling check.
- For mapless non-writable managed lobbies and arenas, omit `workers.generation`
  from pinned TOML. The current [node renderer](../../crates/atoll-node/src/artifacts.rs)
  supplies at least one worker per pool and replaces the storage settings with
  its private `world` directory. The server translates this combination for
  empty terrain to disposable read-only storage and a zero generation budget.
  An explicit count rendered as one is indistinguishable from that default.

## Revisions and live changes

Startup logs a JSON settings report with the profile version, compiled and
enabled names, effective policies, applied revision and first tick. Revision
defaults to 1. For a live change, increase `server.revision`, change
`simulation_distance` and send SIGHUP to a standalone Unix server. Embedded
hosts call `RunningEngine::apply_settings` with the full candidate and read
`effective_settings()` for the latest successful acknowledgement. Managed
processes use immutable launch files.

The pre-tick queue checks the monotonic revision, updates active simulation
areas for that tick, replaces stationary players' tickets and notifies Java
clients. Check the active chunk count after the tick completes. Invalid or
stale requests leave the applied state intact. Listener, storage, generated
registry version, feature and other startup changes return a nonempty
`restart_required` list with the **current** revision and values. Mixed
requests never partially apply. A different registry version or missing compiled
feature also requires a compatible artifact. See the [settings API](../../crates/atoll-pumpkin/src/settings.rs)
and [stationary-player test](../../crates/atoll-testkit/tests/distros.rs).

## Add a distro

1. Add the name and versioned defaults in [distro.rs](../../crates/atoll-pumpkin/src/distro.rs).
   Keep defaults independent of the build so a missing implementation is diagnosed.
2. Select the smallest additive feature set in the two Cargo manifests and
   extend the [CLI profile check](../../crates/atoll-server/src/lib.rs). Add
   host gates and a patch-log entry if a new subsystem needs them.
3. Exercise the profile in the [subprocess test](../../crates/atoll-server/tests/distros.rs)
   for both the default and specialized builds. Verify disabled work at the
   engine boundary, add a matrix column and record measurements. Coordinate
   manifest vocabulary and policy changes with the control plane before scheduling.

## Idle measurements

The [testkit-backed probe](../../crates/atoll-server/tests/distros.rs) launches
each child in a new directory with offline authentication on loopback and an
OS-assigned port. It times spawn through a successful Java status ping and pong,
samples only the child's resident bytes one second later with zero players, then
joins a bot, waits for terrain and checks persistence after SIGTERM.

```sh
ATOLL_DISTRO_SAMPLES=4 cargo test -p atoll-server --test distros -- --nocapture --test-threads=1
ATOLL_DISTRO_SAMPLES=4 cargo test -p atoll-server --no-default-features --features lobby --test distros -- --nocapture --test-threads=1
```

Repeat the second command with each feature name. The probe defaults to one
launch per profile. For the table, discard the first launch of each profile
and take separate medians of the next three startup times and resident sizes.
Each launch uses a new instance and world. OS caches remain warm. These are
local observations on a shared 8-core Apple M1 (4 performance and 4 efficiency
cores), 16 GB RAM, arm64 macOS 27.2.1, rustc 1.100.1, unoptimized test builds
with line tables. Use the results for comparison on this host. Step 30 covers
loaded-server benchmarks.

### Specialized binaries

| Distro | Disk size (MiB) | First launch (ms) | Warm startup (ms) | Idle RSS (MiB) |
|---|---:|---:|---:|---:|
| Lobby | 154.15 | 2,301 | 46 | 44.61 |
| Arena | 154.15 | 2,286 | 42 | 44.56 |
| Build | 157.95 | 2,058 | 31 | 47.70 |
| Survival | 160.57 | 3,871 | 44 | 47.84 |
| Dev | 160.57 | 2,958 | 33 | 47.52 |

### All-in-one binary

The default executable occupied 160.57 MiB on disk. Its first launch took
1,893 ms with lobby selected. The other four profiles reused that executable.
The first launch timings include any OS work on a newly linked
binary, so use the warm medians when comparing profiles.

| Distro | Warm startup (ms) | Idle RSS (MiB) |
|---|---:|---:|
| Lobby | 23 | 44.97 |
| Arena | 27 | 45.22 |
| Build | 61 | 47.53 |
| Survival | 38 | 48.20 |
| Dev | 36 | 47.59 |

The clearest packaging difference here is the smaller static executable.
Idle RSS differed by less than 1 MiB between builds of the same profile.
The static profiles also avoid allocating a generation pool, even in the
all-in-one build. The [simulation test](../../crates/atoll-pumpkin/src/capabilities.rs)
checks that distinction in a loaded world. The short runs do not establish
a consistent startup speedup or a CPU budget under load.
