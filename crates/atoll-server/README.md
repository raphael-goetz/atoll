# Atoll server

`atoll-server` runs one embedded Java Edition server per process. The pin is
`d93303e89fb90750181d11867d7492383399a1c2` ([vendor/PATCHES.md](../../vendor/PATCHES.md)).
It supports Java **26.4.1**, protocol **779**, world data **5141** and resource
pack format **104.0**. [Pumpkin-MC/Pumpkin/crates/pumpkin-data/src/generated/game_version.rs](../../vendor/pumpkin/crates/pumpkin-data/src/generated/game_version.rs)
supplies the version constants. See the [item runtime](../../docs/architecture/items.md)
for inventory behavior and hooks.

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

- `--distro lobby`, `arena`, `build`, `survival` or `dev` selects versioned
  defaults. A named profile can start without the implicit `atoll.toml`.
  Explicit TOML fields override the profile. See the [capability matrix,
  specialized builds and live reload guide](../../docs/architecture/distros.md).
- `--port` overrides `port`. With port zero the OS selects a port and the
  startup log reports it.
- `--data-dir` overrides `data_dir`. The default is `.atoll/server` under the
  user's home directory. Relative paths resolve from the launching directory.
  Use a separate writable directory outside the checkout for each instance.
- `world` selects `"void"` or `"flat"` when creating a world. An existing
  world's generator takes precedence. Access lists and the user cache live
  under `data_dir/data/`. Lobby only reads existing access lists and skips
  the user cache.
- Ctrl-C and, on Unix, SIGTERM close admission immediately. Set
  `drain_grace_seconds` in `[server]` to let connected players leave before
  the server disconnects them (default 0). The server then logs the save or
  discard outcome and exits with an error on failure. Set `RUST_LOG` to
  change the tracing filter.

See [crates/atoll-server/src/lib.rs](src/lib.rs) and
[crates/atoll-pumpkin/src/config.rs](../atoll-pumpkin/src/config.rs).

## Standalone public chat

Direct Java logins use one [public chat pipeline](../atoll-pumpkin/src/chat.rs)
per running engine. Pumpkin validates each message first. The engine respects
cancelled events, restricted recipients, hidden players, disabled chat and
isolated match worlds. It sends approved text as unsigned chat. Only a `mask`
rule below masks a message, as a whole and for every player alike. A client that
[asks for filtered text](../../docs/architecture/chat.md#text-filtering-requested-by-the-client)
gets the same text. The [standard defaults](../../docs/architecture/chat.md)
include duplicate detection, sender and channel quotas, and a 15-minute,
64 MiB rolling public buffer. A trusted host can obtain the network and
history with `RunningEngine::chat_history`.

The optional table below replaces the empty rule list and retains the
standard quotas. The first matching rule wins. Restart to apply changes.

```toml
[server.chat]
rules = [{ matcher = { pattern = "spoiler" }, action = "mask" }]
```

The same table accepts `limits` and `public_window` using the
[chat settings](../atoll-types/src/chat/mod.rs). The engine revision
identifies the loaded rules. Player references, quotas and evidence last
for the engine lifetime. Standalone dispatch covers public chat, `/me`,
`/say` and `/teammsg` from players and sends in a player's name, which share
one quota and one history. Other commands remain with Pumpkin, including
`/msg`, `/tell` and `/w`, which the rules do not filter, and there is
no network sanctions or social authority for direct logins. Forwarded servers reject a local chat table
and leave dispatch to the proxy.

## Managed launch

`atoll up` launches a fresh copy of the running executable for each lobby.
The [shared entry point](src/lib.rs) handles the same arguments, signals and
runtime link as the standalone server. The child runs in its own generation
directory, with no management credentials or control database handle.

The [node monitor](../atoll-node/README.md) supplies a one-use registration
through an inherited pipe. Running the CLI directly needs no monitor or
control service. A failed managed registration stops startup. The child
reports preparing while it verifies the assigned limits, capabilities and
content, opens the world and starts the ticker. It reports ready after two
completed ticks, serving when players are connected, and ready again when
empty. The monitor checks the assigned listener independently.

The managed runtime samples the process and engine every 250 ms. Its
[metrics](../atoll-observe/src/runtime.rs) count Java connections including
spectators and count non-spectators separately as participants. The template's
`capacity.players` and optional `capacity.custom.participants` set the
respective routing limits. Managed forwarding requires a
[reservation handoff](../atoll-control/src/handoff.rs) on the trusted loopback
connection before Velocity login. The runtime verifies the assignment and
expiry, then checks the signed-in profile, connection ID, role and actual
[Java load acknowledgement](../atoll-pumpkin/src/arrival.rs). A one-use
loopback stream carries proof back to the proxy for the authority to commit.
Failed or expired confirmations close the connection. Standalone servers
keep their existing Java handshake.

For a pinned content release, provision the SDK's verified offline cache at
`data_dir/kraken-cache-v1` and include the following top-level table in the
template configuration. Use the grant's projection fingerprint and the
identity of an entry required by this runtime.

```toml
[content]
consumer = "<consumer>"
environment = "dev"
projection = "<projection digest>"
required_entry = "<content id>"
schema = "atoll.message"
```

The [loader](src/content.rs) supports Kraken's default JSON compiler profile
and built-in presentation schemas. It checks the release of the compiled
entry against the template pin. On a managed node the first three fields come
from the node. A template can still set `required_entry` and `schema`, both or
neither. The server then does not start with a release that lacks this entry
and refuses a live update to one. An unavailable or incompatible release or a
required pack blocks readiness, as does a [staged game
build](../../docs/architecture/game-host.md) that the arena rejects. Omit both
the table and the release pin for a world without managed content.

On drain the server closes admission before acknowledging the request.
Current sessions can leave until the rendered grace period expires. The
engine then disconnects remaining players and completes its coordinated
shutdown. The node receives a saved checkpoint generation and digest, a
discard acknowledgement or a failure. The [acceptance test](tests/runtime_link.rs)
drives these stages through an enrolled node and a real Java bot.

## Custom items

Add a top-level table to the server configuration to install a Java 26.4.1
item registry at startup. Omit it to run without a custom registry.

```toml
[items]
release = "<release ID>"
manifest = "<64 lowercase hex digits>"
locale = "en"
```

Use the release ID and `manifest` digest from the same
[published build](../atoll-pack/src/host/mod.rs). The digest is the BLAKE3
of the exact private manifest bytes. Keep the original JSON encoding.
`locale` defaults to `en` and selects names and lore for the whole instance.
Restart the server to change these settings.

- **Standalone** servers read `data_dir/items/manifest.json` and
  `data_dir/items/registry.json`. Copy both private artifacts from the build.
  Keep them separate from publicly hosted ZIPs.
- **Managed** servers also require the verified `[content]` cache described
  above. Its required entry, the template's `content_release` and
  `items.release` must resolve to the same release. The
  [loader](src/items.rs) uses the entry's `manifest` and `registry` artifacts
  when the Kraken projection includes both. If it includes neither, provision
  the two private files as for standalone. A partial pair fails startup.

The [managed loader](src/content.rs) uses Kraken's default JSON compiler
profile. Choose a projection with a compatible required entry such as
`atoll.message`. The loader does not register required pack UUIDs, so
[pack-dependent schema rows](../atoll-kraken/src/builtin/client.rs) such as
`atoll.item` cannot appear in that projection. Installing the registry leaves
the template's required-pack restriction in force. The
[proxy](#pack-dependent-content) handles client downloads separately.

The server checks the manifest digest, Java target and
[registry integrity](../atoll-pack/src/compiler/archive.rs) before binding.
After a successful tick-boundary installation, the [managed runtime](src/runtime.rs)
reports `items` and the full manifest digest in its capabilities.

### Give an item on a managed server

Use the [engine operations](../atoll-ops/src/items/engine.rs) with
`network_id`, `group_id`, `instance_id`, `generation` and `release`.
They require an unrestricted content view and a current runtime report
matching the published build. With `content.read`, call `item.engine.list`
or add the permanent item `id` for `item.engine.get`.

With `content.write`, add `id`, `player` (UUID) and `count` for one stack.
Plan and apply `item.deliver`. [`item.give`](../atoll-ops/src/items.rs)
only previews a stack. Apply returns a queue receipt and a `request` ID.
Grants share the [console queue](../atoll-control/src/access.rs) with other
commands. Each instance accepts up to five commands per ten seconds and
commands expire after one minute. The [server](src/console.rs) rechecks
the release, manifest, recipient and inventory space at execution.
Forwarded players must also have the matching base pack applied.
Direct logins rely on the operator to provide the pack. See
[custom items at runtime](../../docs/architecture/items.md) for the item
hooks, cooldowns and retired-item fallback.

Call [`item.delivery.get`](../atoll-ops/src/instances/item_status.rs) with
`content.write`, the same network, group, instance and generation, and
`request` in place of `release`. Only `delivered` confirms insertion.
Other outcomes are `offline`, `inventory_full`, `rejected` and `unavailable`.
The owning node reads the last 32 results for this generation from
[`data_dir/item-deliveries-v1.json`](../atoll-ops/src/item_delivery.rs).
An `unknown` result may be pending or no longer retained.
Check again with the same request ID. Never issue a second grant based on
`unknown` alone.

## Behind the proxy

Start from the [combined example](../atoll-proxy/atoll.example.toml) or
enable the entire `[server.forwarding]` table in the [server example](atoll.example.toml).
Give the backend a separate port and keep the listener on loopback or a
private network. The setting `trusted_proxies = ["localhost"]`
allows IPv4 loopback without a DNS lookup. For remote proxies, supply a
nonempty array of their exact numeric source addresses. The listener drops all
other TCP peers before reading a handshake, including status requests.
Every login still requires a signed Velocity modern response to the
backend's outstanding query.

Point `secret_file` at the same private file as the proxy, relative to the
launching directory or by absolute path. Create it with the proxy's
`--generate-secret` option or use one UTF-8 line of 32 to 4096
bytes generated from strong randomness and restrict read access to the
two services. A trailing line ending is ignored. Restart both services to
rotate the key. A missing file, invalid key or empty peer list prevents startup.
The backend link carries unencrypted traffic. Keep it isolated even when
forwarding is enabled.

With forwarding configured, the proxy owns account verification and client
encryption regardless of the server's `online_mode` setting. Keep the proxy
in online mode for public use. See [the proxy guide](../atoll-proxy/README.md),
[the engine adapter](../atoll-pumpkin/src/lib.rs) and
[Velocity verification](../../vendor/pumpkin/crates/pumpkin-core/src/net/proxy/velocity.rs).

### Pack-dependent content

The [proxy](../atoll-proxy/README.md) coordinates the player's stack. It sends
the current gate to the backend before acknowledging Finish, then updates it
during play. The [engine adapter](../atoll-pumpkin/src/packs.rs) installs the
private channel only for forwarded connections. Use only proxies that reserve
`atoll:pack_gate` and reject client writes to that channel on both packet
tables. No client extension is needed.

Keep one [`ViewerPacks`](src/packs.rs) per viewer and call `refresh` at the
rendering boundary with the release of the local registry. Rebuild the viewer's
representations when it returns true. A hold, disconnect or release mismatch
withdraws pack-dependent content. An unavailable optional base uses the
configured vanilla item material and label. Read `visible()` for layer-specific
decisions. Use `RunningEngine::pack_gate` outside the ticker to inspect the
latest proxy state. A player's gate cannot establish that the server has
installed or verified a template's required pack artifacts.

### Custom blocks

When the pinned release has blocks, the [block loader](src/blocks.rs) installs
them right after the engine starts. It reads the same `registry` artifact as
the actor loader, so grant it the same way. Items and blocks come from one
release. Viewers see carriers only once the proxy reports that release's base
pack usable. Others see each block's fallback. Read-only terrain skips
installation. The [block runtime](../../docs/architecture/block-runtime.md)
covers placement, breaking, views and the world sidecar.

### Testing released actors

The [managed actor handler](src/actors.rs) accepts `actor.spawn`, `actor.play`,
`actor.stop` and `actor.remove` through the generation-scoped console queue.
Each request names the instance, its generation and an operator-chosen numeric
actor alias. Spawn adds the release, rig content ID and anchor in blocks.
Play takes the exact imported clip name. Stop fades to the bind pose. Remove
releases the alias. Aliases expire on restart. The receipt confirms queueing.
Check the instance log for a rejected request.

Provision the [verified Kraken cache](#managed-launch) with the default
compatibility profile. The rigs, clips and bone names come from the private
registry of the published Java pack, which the node stages next to the
release. The [live test](src/actors/tests.rs) shows how to compile and
provision a rig. The loader checks the release and the registry digest before
spawning. Only sessions with the matching usable
base pack see the [actor's displays](../../docs/architecture/actor-runtime.md).

### Released mobs

The [mob loader](src/mobs.rs) installs the mobs of the release before play and
accepts `mob.spawn` and `mob.clear` through the same queue. See
[custom mobs](../../docs/architecture/mobs.md).

### Sanctions on managed sessions

For network sanctions, require forwarding and admit traffic only from
[proxies](../atoll-proxy/README.md) using the network's moderation feed.
Keep the backend listener private. A standalone server accepting direct
logins has no network policy replica. The runtime can require the
[`velocity` capability](src/runtime.rs) to reject a template that omits
forwarding.

The managed proxy dispatches player chat itself and checks commands before
forwarding them, including signed commands and the
[pinned aliases](../atoll-proxy/src/commands.rs).
Register custom chat commands and their aliases with the proxy before
enabling them. The [engine adapter](../atoll-pumpkin/src/config.rs) disables
external plugins. Forwarded sessions skip the
[standalone chat handler](../atoll-pumpkin/src/chat.rs).
[`TickContext::broadcast`](../atoll-pumpkin/src/tick.rs) is a trusted system
announcement. Never use it to relay player text.

The edge cannot inspect commands generated inside a backend, such as
datapack functions, or changes made by a future command preprocessor.
Before enabling extensions that act for players, the adapter needs a final
policy hook after [chat mutation](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/play/chat_message.rs)
and [command preprocessing](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/play/chat_command.rs).
Send programmatic player messages through the same
[final channel check](../../docs/architecture/chat.md#part-b-integration)
with the authenticated sender and current session.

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
cargo test --frozen -p atoll-server --test all boot::
```

[crates/atoll-server/tests/all/boot.rs](tests/all/boot.rs)
starts a temporary offline void world on a loopback port, checks Java status
and the pong echo through `atoll-wire`, then allows ten seconds for shutdown.

## World storage

Choose the storage policy in `[server.storage]` before starting the server.
All relative paths resolve from the launching directory. A `source` points
to the directory containing `level.dat`. Keep it immutable and separate
from the instance's writable paths.

| `mode` | What happens to changes |
|---|---|
| `"writable"` (default) | The server opens or creates a persistent world in `directory`, which defaults to `data_dir/world`. |
| `"read-only"` | Read from `source` or omit it with `missing_chunks = "empty"` for a disposable void. [Lobby](../../docs/architecture/distros.md#serving-a-lobby) forbids terrain edits and opens a map in place. Without one it puts a platform under the spawn. Other profiles discard live changes and temporary storage on shutdown. Omit `directory` and `writer_generation`. |
| `"copy-on-write"` | Reads fall back to `source`. Changes persist in an instance overlay at `directory` (default `data_dir/world`). Keep the same base when reopening it. Stop the instance and discard its overlay to reset the map. |

The arena distro hosts several disposable matches in one process, each in
memory on a published snapshot. See [Hosting arena matches](../../docs/architecture/distros.md#hosting-arena-matches).
To run a single persistent match per process instead, replace the example's
storage table.

```toml
[server.storage]
mode = "copy-on-write"
source = "maps/arena"
directory = "instances/match-1/world"
missing_chunks = "empty"
```

`missing_chunks` controls access beyond stored terrain. The default
`"generate"` uses the world's generator. `"empty"` (also `"void"`) supplies air and
`"reject"` refuses the load. Both disable explicit generation requests.

### Import an older map

Startup checks the level metadata and scans terrain and entity regions for
older data versions. It refuses a map that needs conversion. To convert a
supported source, use a **new, empty writable directory** for a one-time import. Set both
`source` and `convert = true`. The source stays intact. Remove both settings
before restarting the copy.

```toml
[server.storage]
mode = "writable"
source = "maps/legacy"
directory = "maps/imported"
convert = true
```

### Writers and checkpoints

Each persistent world or overlay has one writer. An OS lock prevents a
second writer from taking over while the first is running. On restart the
writer generation advances automatically. A supervisor can supply
`writer_generation` in `[server.storage]` instead. It must exceed the last
generation, even when the previous process has stopped. This fence assumes
local storage with working OS locks. A supervisor must wait for the previous
writer to release its lock before starting a replacement.

The embedded host exposes `RunningEngine::checkpoint()` and
`RunningEngine::drain(grace)`. Read-only worlds report `Discarded`.
Persistent checkpoints coordinate player data, terrain, block entities,
entity regions, points of interest and level metadata. A required write
failure fails the checkpoint. Only a verified checkpoint advances the
`.atoll/CURRENT` manifest in the world or overlay directory. An explicit
`checkpoint()` pauses simulation while it copies, syncs and verifies the files.

Periodic checkpoints use `RunningEngine::background_checkpoint()`. The game
continues during the initial copy and final verification. One tick flushes
pending writes. A later tick flushes again, checks for changes and copies
what remains. If the check and copy exceed their budget, the previous
checkpoint stays current. See the [backup guide](../../docs/architecture/backups.md#how-current-a-world-in-a-backup-is)
for the schedule and limits.

Each distinct checkpoint stores a full copy of the world or overlay. Allow
space for the current and previous distinct checkpoints and a temporary
copy. After publishing a new digest, the server removes older copies.
A backup reading one can delay its removal until a later publication.

To recover, stop the writer and read `digest` from `.atoll/CURRENT`. Copy the
contents of `.atoll/checkpoints/<digest>/`, including hidden files, into a
fresh directory. Set `directory` to that copy. For an overlay, keep the same
`source`.

See [crates/atoll-pumpkin/src/storage.rs](../atoll-pumpkin/src/storage.rs),
[crates/atoll-pumpkin/src/checkpoint.rs](../atoll-pumpkin/src/checkpoint.rs),
[crates/atoll-testkit/tests/all/storage.rs](../atoll-testkit/tests/all/storage.rs)
and [Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/level.rs](../../vendor/pumpkin/crates/pumpkin-world/src/level.rs).

## Runtime controls

Each embedded engine owns its listeners, access lists, player cache, worker
pools and tick queue. Engines can run concurrently in one process with distinct
writable directories. Startup waits for the first complete tick.

For in-process Java clients, `RunningEngine::connect_java()` opens a bounded
duplex stream with the usual login and admission checks. Forwarding-only
backends require a trusted TCP peer. Call `request_stop()` repeatedly if needed
and await `wait()` to verify teardown. The [sibling test](../atoll-testkit/tests/all/embedded.rs)
joins two engines with `Bot::connect_embedded` and checks a broadcast on one
after the other fails its final save.

Use `[server.workers]` to set positive thread counts for `simulation`, `compute`
and `chunk_io`. Set `generation` to a positive count for generated terrain
or zero for `empty` or `reject`. In the full binary without a named profile,
each enabled pool defaults to one worker. The dedicated ticker, chunk
scheduler and host Tokio runtime are separate. Set `command_capacity` in
`[server]` to bound the pre-tick queue (default 256). In `[server.capabilities]`,
`chunk_saving`, `daylight_cycle` and `weather_cycle` default to true for
an unnamed writable world in that binary.
Disabling chunk saving still permits world metadata and player saves. With
this setting, persistent worlds refuse explicit checkpoints and report
discarded terrain on drain. No checkpoint manifest advances.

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
