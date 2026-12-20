# Atoll server

`atoll-server` runs one embedded Java Edition server per process. The pin is
`d93303e89fb90750181d11867d7492383399a1c2` ([vendor/PATCHES.md](../../vendor/PATCHES.md)).
It supports Java **26.4.1**, protocol **779**, world data **5141** and resource
pack format **104.0**. [Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/game_version.rs](../../vendor/pumpkin/crates/pumpkin-data/src/generated/game_version.rs)
supplies the version constants. The Atoll content schema is scheduled for step 31.

## Run locally

From the repository root, build and launch with the example settings.

```sh
cargo run --locked -p atoll-server -- --config crates/atoll-server/atoll.example.toml
```

By default the CLI reads `./atoll.toml`. Copy the
[example](atoll.example.toml) to that location to customize the `[server]`
table. The server binds to IPv4 loopback and requires authenticated logins by
default. Set `bind_address` to a numeric interface address to change the bind.
Use `online_mode = false` only for isolated tests where clients are trusted.
A server list ping needs no account or internet access.

- `--port` overrides `port`. With port zero the OS selects a port and the
  startup log reports it.
- `--data-dir` overrides `data_dir`. The default is `.atoll/server` under the
  user's home directory. Relative paths resolve from the launching directory.
  Use a separate writable directory outside the checkout for each instance.
- `world` selects `"void"` or `"flat"` on first boot. The world lives in
  `world/` and Pumpkin's access lists and user cache live in `data/`, both
  under the instance directory. An existing world's generator takes precedence.
- Ctrl-C and, on Unix, SIGTERM stop admission and wait for Pumpkin to save
  and stop. Set `RUST_LOG` to change the tracing filter.

See [crates/atoll-server/src/main.rs](src/main.rs) and
[crates/atoll-pumpkin/src/config.rs](../atoll-pumpkin/src/config.rs).

## Build inputs and offline test

The first build needs the Cargo dependencies and the matching vanilla server
data. [Pumpkin-MC/Pumpkin/crates/pumpkin-data/build.rs](../../vendor/pumpkin/crates/pumpkin-data/build.rs)
extracts a local server JAR supplied through `PUMPKIN_MINECRAFT_SERVER_JAR`,
or downloads one if the file is absent. It reuses the extracted
`vendor/pumpkin/assets/datapack/data/minecraft/` directory on later builds.
Preserve the complete datapack tree in the same checkout. The script checks
directory presence only. A partial cache needs to be restored from a complete
copy. [Pumpkin-MC/Pumpkin/.gitignore](../../vendor/pumpkin/.gitignore) excludes
the extracted tree.

With dependencies and vanilla inputs cached, run the following commands.
Cargo's `--frozen` applies to Cargo itself. The cached datapack is what keeps
the build script offline. Cargo may replay download warnings from the first
build. The cold profile below ran the script again with the cache present
and produced no download warnings.

```sh
cargo build --frozen -p atoll-server
cargo test --frozen -p atoll-server --test boot
```

[crates/atoll-server/tests/boot.rs](tests/boot.rs)
starts a temporary offline void world on a loopback port, checks Java status
and the pong echo through `atoll-wire`, then allows ten seconds for shutdown.

## Storage and lifecycle limits

**Use a writable copy of any existing map.** Pumpkin can convert region and
entity files on open, remove the original files after conversion and rewrite
level metadata on save. Some save errors only reach the log. Read-only and
copy-on-write storage and full checkpoint reporting belong to step 22. See
[Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/level.rs](../../vendor/pumpkin/crates/pumpkin-world/src/level.rs),
[Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/chunk/io/converter.rs](../../vendor/pumpkin/crates/pumpkin-world/src/chunk/io/converter.rs)
and [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/server/mod.rs](../../vendor/pumpkin/crates/pumpkin-core/src/server/mod.rs).

Each embedded engine owns its listeners, access lists, player cache, worker
pools and tick queue. Engines can run concurrently in one process with distinct
writable directories. A file lock prevents a second writer in the same directory.
Startup waits for the first complete tick. Shutdown reports ticker failures
and errors returned by player, map, dimension and level saves.

Use `[server.workers]` to set positive thread counts for `simulation`, `compute`,
`generation` and `chunk_io`. Each defaults to one. The dedicated ticker, chunk
scheduler and host Tokio runtime are separate. Set `command_capacity` in
`[server]` to bound the pre-tick queue (default 256). In `[server.capabilities]`,
`chunk_saving`, `daylight_cycle` and `weather_cycle` all default to true.
Disabling chunk saving still permits world metadata and player saves.

See [crates/atoll-pumpkin/src/lib.rs](../atoll-pumpkin/src/lib.rs)
and [crates/atoll-pumpkin/src/tick.rs](../atoll-pumpkin/src/tick.rs).

## Debug baseline

One local run on 2026-12-20, macOS arm64, rustc 1.100.1. Other builds ran
concurrently. Use these numbers for initial sizing only.

| Measurement | Observed |
| --- | ---: |
| Cold debug build, dependencies and vanilla inputs cached on disk | 584.53 s |
| Repeat build with the same command | 31.59 s |
| Shared target directory growth during the cold build | 9.17 GiB |
| Portion in the new server build profile alone | 4.64 GiB |
| Debug executable | 148,304,544 bytes (141.43 MiB) |
| Process launch through first successful Java ping | 2.36 s |
| Resident memory after 30 seconds idle | 23,298,048 bytes (22.22 MiB) |

The measurement used an empty profile directory inside the shared target to
avoid clearing anyone else's cache. The profile inherits the workspace
[dev settings](../../Cargo.toml). The complete target grew from 4,823,940 to
14,437,680 KiB by `du -sk`, including concurrent work. The dedicated profile
accounted for 4,860,256 KiB. Timings are wall clock.

```sh
cargo build --frozen -p atoll-server --profile atoll-cold-s07 \
  --config 'profile.atoll-cold-s07.inherits="dev"'
```

A Rust probe launched the resulting executable with a fresh temporary
directory, the example config with online mode disabled, and `--port 0`.
It read the assigned port from the ready event and used
[crates/atoll-wire/src/status.rs](../atoll-wire/src/status.rs)
to check version, protocol, MOTD, capacity and pong. It sampled the child
process's RSS through `sysinfo` 30 seconds after that ping, with no players
connected. SIGTERM stopped the void server cleanly. A separate flat-world
run passed the same checks and exited cleanly on SIGINT.
