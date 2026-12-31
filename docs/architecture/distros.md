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
| New world preset | Normal needs generation | Void | Void | Flat | Normal | Flat | Restart |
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
| Dynamic lighting | `dynamic-light` | Absent | Off | On | On | On | Restart |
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
| Game components with explicit host imports | Managed match host | Absent | Supported | Absent | Absent | Supported | Dev can reload |
| Private outlines and tick profiling | Managed Dev | Absent | Absent | Absent | Absent | On request | Live |

Lobby reads baked light from the published map. Arena hosts several matches
and defaults to full brightness. Games can [use the map's light](#dynamic-lighting).
Automatic spawning controls natural,
special, world generation and spawner populations. Explicit summons and saved
mobs have separate lifecycles. Player movement, collision and projectiles stay
available with environmental updates disabled. The host command queue stays
available when game commands are disabled. The
[operator console](../../crates/atoll-pumpkin/src/console.rs) then still
answers `list` and `say`.

The [server features](../../crates/atoll-server/Cargo.toml) select the
[adapter features](../../crates/atoll-pumpkin/Cargo.toml). The Lobby build
omits generation dispatch and its pools, the AI driver and goal registration,
automatic spawners, optional redstone and fluid behaviors, tick dispatch,
light propagation and the region write worker. It retains shared entity and
chunk types, generator metadata, collision, region readers and temporary
level initialization. Arena also includes light propagation. Build includes
the three optional environmental systems so builders can enable them
independently, subject to the dependencies below.
All Atoll artifacts omit Pumpkin's native loader and watcher dependencies.
Velocity forwarding replaces direct authentication when configured. The
listener, authentication policy, MOTD and data directory require a restart.
See [patches P012–P023](../../vendor/PATCHES.md).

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

[server.lobby]
spawn = [0, 64, 0]
border_diameter = 512
time = 6000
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
  With no source they require `empty` and initialize a disposable void world,
  in a lobby with a platform under the spawn.
  Arena keeps changes private. Lobby rejects terrain changes entirely.
  Persistent copy-on-write overlays require a source and a write-capable
  artifact. Conversion requires a separate writable copy with chunk saving
  enabled. See [storage and checkpoint rules](../../crates/atoll-server/README.md#world-storage).
- Redstone requires block ticks. Chunk saving requires dynamic lighting to
  keep uniform full-bright values out of persisted maps. A profile can enable
  only the capabilities compiled into the artifact. Game rules may further
  pause enabled systems.
- The [node renderer](../../crates/atoll-node/src/artifacts.rs) applies the
  managed manifest's distro and rejects conflicting TOML. The
  [runtime contract](../../crates/atoll-control/src/runtime.rs) supplies required
  capabilities, writability and the development flag. The
  [server](../../crates/atoll-server/src/runtime.rs) checks those requirements
  before loading content or accepting players. It reports enabled names to
  the node. Dev must load a requested game before readiness.
  The control plane's [manifest allowlist](../../crates/atoll-control/src/manifest.rs)
  is still a separate pre-scheduling check.
- For mapless non-writable managed lobbies and arenas, omit `workers.generation`
  from pinned TOML. The current [node renderer](../../crates/atoll-node/src/artifacts.rs)
  supplies at least one worker per pool and replaces the storage settings with
  its private `world` directory. The server translates this combination for
  empty terrain to disposable read-only storage and a zero generation budget.
  An explicit count rendered as one is indistinguishable from that default.

## Development sessions

Dev is a full-featured creative sandbox for testing. It has no throughput
target. Standalone use requires an explicit environment, for example
`atoll-server --distro dev --environment dev --data-dir workshop`. That
starts a writable flat world. Managed launches require the environment
named `dev` with production disabled. Control checks the group, the node
checks the assignment and the server checks its authenticated startup
requirements. A standalone process has no management link for diagnostics.

`atoll up` publishes a [starter template](../../crates/atoll/src/up/seed.rs)
named `dev` without starting another process. It uses the bundled runtime,
local forwarding, a disposable flat world, eight seats, view distance three
and simulation distance two. Each start reserves one port and the template's
startup budget. A local lobby and a session can occupy both default ports.
Stop the session before a lobby rollout if there is no replacement capacity.
An empty session [expires automatically](autoscaling.md#development-sessions).

**Servers**, **Add servers**, **Development** in Studio creates a group from a
template of its own. This input to `group.create` does it with the starter
template and follows a Kraken environment from the start.

```json
{
  "network_id": "<network>",
  "name": "workshop",
  "environment": "dev",
  "kind": "dev",
  "template_id": "<template>",
  "revision": 1,
  "follow": "dev"
}
```

Omit `follow` to use the template's release. A session without match slots takes
most releases while it runs, and players stay connected. A session with match
slots always gets a new server, and its current matches finish on the old one.
A host shared with production is supported only with enforced kernel filesystem
isolation and delegated cgroup v2 limits for CPU, memory and process counts.

`group.scale` with zero replicas closes an empty session at once. One with
players, a reserved seat or a waiting match command stays until it has been
empty for the idle time. Capacity returns after the node confirms exit.

Publish a revision with `world` set to `writable` for persistent terrain and
player saves. Omit `follow` for lasting world edits. For matches choose a disposable world and set
`capacity.matches` to 1–32. This enables the [arena interfaces](#hosting-arena-matches)
on Dev. A game needs both a component and its manifest. Each match opens a
private world from the assigned map or empty terrain.

A match plays by the arena's rules on every profile. Its participants arrive in
Survival, also after a reconnect. A spectator seat stays a spectator, and an
operator's `/gamemode` holds until that player's next login. The match world
has no automatic mob spawning, spawner blocks, raids, weather, daylight cycle
or random block ticks. Mobs that the game spawns still appear. The server's own
overworld keeps the creative mode and the cycles of Dev.

Some differences from Arena remain, because they are fixed per server.
Redstone, scheduled block ticks and flowing fluids run on Dev, so a lamp
switches, sand falls and water spreads where Arena leaves them still. Vanilla
mobs that a game spawns have AI on Dev and stand still on Arena. Dev uses
the map's light by default. The built-in commands work on Dev only.
Neither profile saves players of a server with match slots. Test a game that
depends on one of these on an `arena` server before you publish it.

The [game host](game-host.md) validates replacements before switching new
matches. Only a deliberate request to restart a particular round changes that
round's guest. Active build overrides end with this process generation.

Dev accepts Kraken releases targeted at other distros. Pin and capability
checks still apply, including map, game and resource pack requirements.
Use normal proxy pack delivery. A standalone raw `manifest.pack` pin
still fails server activation.
Follow an environment or pin a release in the template. The action bar reads
the release the server reports as active. The managed `dev_debug` and
`hot_reload` capabilities identify diagnostics and support for trying a new
game build. No profiler listener, file watcher or native plugin is required.

The [development guide](../guide/dev-server.md) explains the controls.
The developer and admin roles include `dev.debug`. `viewers` in
`dev.profile.get` lists up to 256 Java logins. Its answer reports the `sequence`
of the last command and whether the server `accepted` it, so wait for it before
sending another command. A reconnect clears the overlay and assigns a new
connection number. Delayed commands for the old login are refused. The action
bar shows tick time, entity and chunk counts, resident memory where available,
the release suffix and the viewer's game build prefix.

A capture stops at the requested time or 1,200 ticks, whichever comes first. The
summary has the final tick count, missed deadlines and mean and peak times in
nanoseconds. Systems appear in descending order of mean time.

Viewer state belongs to one Java connection. Private block displays outline
nearby objects and regions without placing blocks or changing collisions.
Each refresh considers up to three nearby objects of each kind within 12
blocks and the first 128 regions of the assigned map. Region lines are
clipped to 24 blocks on each axis. A frame has at most 180 object and 36
region lines. A congested connection skips refreshes. Custom block and
mutable furniture collisions belong to the main overworld. Match worlds
show their paired interactions and region boundaries. Furniture baked
into a map has no separate live collision record.

The [tick sampler](../../crates/atoll-pumpkin/src/tick/profile.rs) folds
completed ticks into one summary. [P150](../../vendor/PATCHES.md) forwards
the engine's existing measurements. Content work is part of command time.
World systems can run in parallel, so their summed work can exceed wall time.
No per-allocation counter is available. See the [node isolation limits](../../crates/atoll-node/README.md)
before running different environments on the same host.

## Serving a lobby

For a managed lobby, publish a read-only `lobby` template with
`map.template.publish`. Choose a reviewed map release or channel. Each new
server pins one revision. Include at least one neutral `start` or `player`
spawn. The first in map key order sets the spawn and border centre. Arrivals
rotate through the starts, including their facing. Keep them inside the
border. Set the integer map field `lobby_time` to a tick from 0 to 23999
to override the group clock. For example, the
[Ghost House forecourt](../guide/lobby.md#open-the-ghost-house-gate) uses 18000 for midnight.

A place in the content, such as a stop of a quest, needs an entry for its map.
Run `map.entry.save` with the map and its release, or choose **Add to Content**
in Studio. Review and publish the draft, then place the click there with an
NPC or a hologram. Run it again after every new release of the map, because the
entry names the exact version that the server has to run.

For scenery beyond the first few chunks, set the integer map field
`lobby_view_distance` to a radius of 2 to 8 chunks. A wider view sends more
terrain on arrival. The client can still choose a shorter distance. Omitting
the field keeps the server setting. The simulation distance stays the same.

Generated maps get sky and block light during staging. The plan shows the
reviewed and delivered digests. If the light is incomplete or stale, the
controller bakes it into a private copy and caches the result by source
digest. It leaves the approved map untouched. Use fully generated, current
Java chunks in native regions, within 24 by 24 overworld chunks and the
8 MiB delivery limit. Save older Pumpkin chunks or Anvil terrain in Build
before selecting them.

For a standalone server, point `server.storage.source` at a complete
native world directory exported by
[`MapStore::export`](../../crates/atoll-world/README.md) or a self-contained
Atoll checkpoint. Choose a safe spawn on the published terrain. The map must
already contain `level.dat` and native Pumpkin regions with baked light. Convert
Anvil on a writable copy before publication. Keep the published directory
immutable for the process lifetime. Roll out a new snapshot by restarting the
instance.

Without a source, or with one that stores no overworld chunk, players find a
[platform](../../crates/atoll-pumpkin/src/lobby/platform.rs) of 9 by 9 stone
blocks directly under the spawn and nothing else. The bundled lobby of
`atoll up` starts like this. The server writes the platform into a temporary
world in its data directory before the engine starts, reads it like any other
map and deletes it at shutdown, so it still generates nothing. After a process
was killed, its `.atoll-platform-*` folder stays in the data directory and can be
deleted while the server is stopped. The source is never changed and must not
contain the data directory. A map with a single chunk anywhere gets no platform, also when
its spawn is in the air. A spawn on the lowest layer, Y -64, leaves no room for
one.

The [storage adapter](../../crates/atoll-pumpkin/src/storage.rs) takes a shared
source lock on Unix and opens regions read-only. Apart from the platform's
temporary world, no scratch world, instance lock file, user cache, player
records or checkpoints are written. Access lists
can be supplied in advance. A managed process with separately pinned Kraken
content still needs its own writable content cache outside the snapshot.
With `missing_chunks = "reject"` the spawn chunk must exist at startup.
Startup [checks each complete overworld chunk](../../crates/atoll-pumpkin/src/lighting.rs)
for populated sky and block light, direct sky, emission, opacity, shape
occlusion and attenuation. Incoming light at a horizontal chunk boundary is
bounded by the brightest possible neighbour. The scan holds one decoded chunk
at a time. Live chunk reads reuse the saved nibbles without a lighting worker.

Lobby enforces adventure mode, read-only storage, disabled simulation
capabilities, no player persistence and no built-in commands even in the full
binary. The three `server.lobby` fields above show the defaults. Spawn is the
feet block, centered on X and Z. The border width is in blocks, centered on
spawn, with a minimum of two. Crossing it corrects the client position.
A player in the air more than 40 blocks below the lowest map start returns to
the shared spawn at the end of the tick, without damage. A lobby without map
starts uses the original limit of 32 blocks below spawn. A player on solid
ground or riding something on solid ground stays until the next jump or step
down. Time is fixed at 0–23999 ticks and the weather stays clear. Players take
no damage and do not spend food. Block interactions still reach event handlers
so a sign or button can act as a trigger. The built-in use, placement, break and
explosion paths cannot alter the map. The [engine test](../../crates/atoll-pumpkin/src/capabilities/physics.rs)
also attempts placement with a held block and direct lower-level edits.

The server prepares registry and tag frames at startup for the pinned Java
version. On join it sends the spawn chunk in the first batch before pairing
nearby players, then prioritizes ready chunks in an outward square spiral.
Each world has its own [FIFO packet cache](../../vendor/pumpkin/crates/pumpkin-core/src/net/chunk_sender/static_chunks.rs)
keyed by protocol, compression and chunk position. Concurrent misses share
one encode. The cache retains at most 4,096 entries and 32 MiB of packet
bytes per world. Eviction permits a later re-encode. Per-connection encryption
still happens after sharing. The [two-client test](../../crates/atoll-testkit/tests/all/storage.rs)
compares the delivered packets, decodes their light layers and checks encoder
counts through `RunningEngine::chunk_cache_stats`.
`RunningEngine::subsystem_work` reports four independent counts for terrain
generation jobs, mob AI steps, natural spawning censuses and comparator passes.
The [profile test](../../crates/atoll-pumpkin/src/capabilities.rs) also exercises
those counters with the corresponding features enabled. A colocated interaction
entity gives an otherwise unpickable block display a clickable target.

## Running Survival

A new Survival world uses Pumpkin's normal overworld generator, seed handling
and spawn search. Leave generation enabled for that first start. To create a
superflat world instead, set `world = "flat"` under `[server]`. The preset
in the applied settings is the request for a new world. A saved `level.dat`
and generator settings take precedence on restart, including older Survival
worlds created with the flat default. The loader refuses to initialize a
nonempty terrain directory that has lost its metadata.

The profile enables persistent terrain and player data, lighting, daylight,
weather, AI, automatic spawning, redstone, block updates and flowing fluids.
Game rules can pause supported systems. A successful checkpoint requires
both player and region flushes. Preserve the last complete checkpoint if
the writer reports a failure. The [Survival test](../../crates/atoll-pumpkin/src/survival_tests.rs)
expands the world, exercises a live mob and the scheduled turn-off of a
redstone lamp, checkpoints a persistent simulated player's inventory and
checks the seed, lamp and item count after reopening the same directory.

Known limits at the [pinned version](../adr/0002-pumpkin-integration.md)
include the following.

- Atoll [starts only the overworld](../../crates/atoll-pumpkin/src/config.rs).
  Nether and End travel are unavailable.
- Pumpkin's [tripwire handler](../../vendor/pumpkin/crates/pumpkin-core/src/block/blocks/redstone/tripwire.rs)
  marks a cut wire disarmed but leaves the shears' durability unchanged.
- The [mob experience calculation](../../vendor/pumpkin/crates/pumpkin-core/src/entity/mob/mod.rs)
  returns the base reward and omits vanilla enchantment processing.

## Hosting arena matches

One arena process hosts several matches. The `[server.arena]` table sets the
number of match slots and the chunk radius that stays loaded around each
match spawn. Both are restart settings. The defaults are four slots and a
radius of two.

```toml
[server]
distro = "arena"

[server.arena]
matches = 4
pinned_radius = 2
```

The arena profile requires read-only storage without chunk saving. Its
primary world stays empty. `RunningEngine::create_match` opens a separate
Pumpkin overworld per match from a published revision, the directory that
[`MapStore::export`](../../crates/atoll-world/README.md) wrote for it.
The snapshot is checked like a lobby source and held with a shared lock while
any match uses it. A match with map lighting pins the entire stored overworld,
including gaps and one surrounding ring of air. The loader creates the known
gaps, margin and empty spawn slots in memory even on a host that rejects
missing chunks. The storage policy still applies elsewhere. A full-bright
match loads terrain outside the spawn area on demand.

The [arena adapter](../../crates/atoll-pumpkin/src/arena.rs) reports a refused
read immediately with the chunk coordinates. For example, a host without a
generator refuses a stored chunk saved halfway through generation. The read
deadline is ten seconds, or 60 seconds for lit maps. This limit excludes
the initial light calculation. The server publishes the world
for ticking and admission only after preparation finishes, including on Dev.
The match is then `ready`. The game calls `start_match` to mark it `running`.
A full instance refuses another match.

Each match keeps its overlay in memory: changed chunks, block entities,
entities, scheduled ticks, scoreboard, weather and time. Nothing is written.
The private match directory holds only empty storage folders and is removed
with the match. Chunks in the pinned area never unload. Unchanged chunks
outside the pinned area unload as usual. A changed chunk stays in memory when it unloads,
together with its block entities, scheduled ticks and entity records, and the
next load returns it instead of the snapshot.
Entity records count as changed once their entities were active.
`MatchInfo::kept_chunks` counts changed chunks kept after unload. It excludes
chunks that have stayed loaded throughout the match. Matches share the snapshot
files and the operating system's page cache. They do not yet share encoded
chunk packets. The lobby's packet cache requires frozen terrain.

Kept chunks cost memory until the match resets or closes. Each holds its block
sections: about 4 KiB for every 16-block section that mixes block types, or
8 KiB past 256 states, and almost nothing for a uniform section. Heightmaps
add about 1 KiB, and block entities, scheduled ticks and entity records add
their own data. The default full-bright light is dropped when a chunk unloads
and applied again when it loads. A chunk with four mixed sections therefore
costs about 17 KiB, and 1,000 changed chunks about 17 MiB. Loaded chunks cost
about 96 KiB more each for their full-bright light. With full brightness,
a long match on a large map grows with the area its players change.

`reset_match` opens a fresh world from the same revision, waits for its
pinned area and swaps it in. If preparation fails or is cancelled before
the swap, the original round remains playable. After the swap the server
disconnects players from the old world and stops it without saving.
All of its overlay is dropped.
Placed players can rejoin at once. `close_match` discards the world, frees
the slot and forgets the placements.

The host places a player with `place_player` before the player connects.
A placed player enters that match. While it resets, the login is refused
before configuration so the player can retry. Unplaced players wait in the
primary world, which is empty on Arena. Chat, tab list entries and join and
leave messages only reach players in the same world. Players respawn at the
spawn of their own match. Entity tracking, sounds and block updates are already per world. A
match host sends a message through the command queue with
`TickContext::broadcast_to_match`, and only that match receives it.
`TickContext::broadcast` stays an instance notice for every player, for
example before a drain. Each match has its own scoreboard and boss bar names.
A custom boss bar reaches only its listed players in the world that owns it.
The host can add or remove a bar with `TickContext::add_match_bossbar` and
`TickContext::remove_match_bossbar`. Reset discards both the scoreboard and
the bars. Raid, wither and dragon bars already belong to
their world. Difficulty is one setting per instance, so a change reaches
every match. Pumpkin's management protocol is disabled.
See [patches P026 to P028](../../vendor/PATCHES.md).

Each runtime report of an arena instance lists its slot capacity and every
match with its number, template, state, reset count and player count. Control
keeps the latest report, so `instance.list` shows the matches over REST, CLI
and MCP. The free slot count is the capacity minus the listed matches.
For a managed arena, set `capacity.matches` on
the template and `server.arena.matches` in the server configuration. The
lower limit applies. Omitting the template limit offers zero managed slots.

Use the same operations through REST, CLI or MCP with `network.scale`.
Supply the `network_id`, `group_id`, `instance_id` and current `generation`
from `instance.list`. The generation prevents an operation meant for a
retired process from reaching its replacement.

| Operation | Additional input | Effect |
| --- | --- | --- |
| `arena.match.create` | None | Open the assigned world, or an empty world for a mapless template. |
| `arena.match.reset` | `match_id` | Disconnect the round, discard changes and reopen the same template. |
| `arena.match.close` | `match_id` | Disconnect the round and release its slot. |

Apply returns a sequence number. Wait for the same sequence in
`runtime.arena.last_command` on `instance.list` before submitting another
operation. The receipt contains the affected match ID on success or null
on failure. The assigned node repeats the current instruction over the
authenticated runtime link until the server acknowledges it. Replaying a
sequence cannot repeat an operation. Draining disables delivery. A pending
command or any open match protects an arena from scale-down even if no
players are present. Closing the last match starts a new idle window.

[Managed matchmaking](../../crates/atoll-control/README.md#managed-matchmaking)
binds each seat to the assigned match slot and reset counter. After every
player arrives, the allocator requests Start and waits for the runtime to
acknowledge it. A reset invalidates offers for the previous round.

For a published map, use `map.template.publish` with a reviewed release
or channel. The controller resolves the channel once per process generation.
The authenticated `node.map` read checks ownership, generation, run intent and
the exact map revision. It revalidates the publication and delivers only the
world files, metadata and referenced region objects. The delivery limit is
8 MiB of decoded objects counting repeated file references, 4,096 references
and 256 regions. A release checks the same limits, so a map that is too
large is refused there and not at the first match. Native terrain and entity regions are required. No implicit
Anvil conversion runs. Template and channel plans skip variants outside these
limits and report the reason when none can start. Open an Anvil import or an
older PCHK revision in Build and publish its new save to prepare it for play.

The child [verifies each object](../../crates/atoll-world/src/delivery.rs)
against the assigned revision, creates a private tree and opens a disposable
world to check the floor and clearance at every overworld start (1 to 128).
The controller commits the node's matching map acknowledgement and the
generation's ready transition together. Created matches report the map's
digest and process template revision. Their resets reuse that exact snapshot.
The [managed link test](../../crates/atoll-server/tests/runtime_link.rs)
covers arena startup, create, reset and close both with and without a map.

The [arena test](../../crates/atoll-testkit/tests/all/arena.rs) runs two matches
of one published flat map in one process. Bots in one match never see chat,
host messages or entities from the other. Blocks, an entity and a scheduled
tick changed in one match stay out of the other match and the snapshot. A
reset during play restores all three, and the instance directory gains no
files. The test prints the time from the reset request to readiness and
asserts that it stays under one second. It also prints the time until a
player is back in. Both matches use the same boss bar name and list the
same players. Bots see only their own bar, and a reset clears it in one
match while the other can still remove its bar. A second test changes a
block 40 chunks from spawn and schedules a tick in another untouched chunk.
Both changes survive unloading and reloading until reset.

### Dynamic lighting

In Studio choose **Light → As on the map** for a game with dark rooms or
working lamps. Ghost House selects this by default. Other templates start
with **Always bright**. In `game.scaffold` set
`values.dynamic_light` to `true`. The Boolean setting `dynamic_light` in the
tested game definition makes `game.deploy` add `"dynamic_light"` to the
manifest's `required_capabilities`. An Arena group without a game can add
the same requirement directly. For a standalone Arena set `dynamic_light = true`
under `[server.capabilities]`. Restart to change the setting for all match slots.

With the default, Arena sends uniform level 15 in both layers and schedules
no lighting work. A match without a snapshot or without stored overworld
chunks also stays uniformly bright, even on Dev or when the game requests
map lighting. With map lighting, the loader reuses saved sky and block
light. It rebuilds unmarked chunks and checks dark layers for missing light
from emitters, open sky and adjacent chunks. Even empty chunks beyond the
map can receive light. A map that marks incorrect nonzero values as complete
can still show daylight under a roof. The client applies the game's time
and weather to sky light.

On Dev and on Arena with map lighting, the stored overworld must fit within
24 by 24 chunks, counting gaps. Deployment checks the revision index and
the server checks the mounted map. Each match holds that rectangle and a
one-chunk margin until reset or close. The margin covers the full horizontal
reach of a level 15 source. The compute pool checks each chunk against its
eight neighbours before play. The snapshot stays unchanged.

Each match propagates block changes on its own tick budget. Players watching
the affected chunks receive changed light sections after the block updates.
Large changes can take several ticks. Each nonuniform section adds about
2 KiB per light layer. Reset opens the original map again.
See [P210–P214 and P228](../../vendor/PATCHES.md) and the
[Java bot test](../../crates/atoll-server/tests/all/arena_light.rs).

## Hosting a build project

Create one [Project](../../crates/atoll-build/src/host.rs) per catalog scope,
map and branch in the trusted host. Share its clones between visitors. Pass a
private storage root and an idle grace period. A standalone Build instance
without a project provider admits spectators only. Starting a process or
possessing its address grants no creative role.

Use the authenticated principal and its verified Java UUID when requesting a
visit. Keep the visit handle until the player leaves. The host checks
`maps.read` and the [branch policy](../../crates/atoll-world/src/access.rs)
before loading a world. Editing also needs `maps.write` and edit grants for
the world. A block change can update neighbors, so a builder whom one
protected region bars can observe the branch but cannot change it with vanilla
tools. [Bulk edits](build-edits.md#regions) stay open to them outside that
region. The engine restores a player's saved data before
applying the project role. The interaction gate follows mutable packet
handlers, and checks for revocation also run on keepalive.

The first visit acquires the branch writer and loads the spawn. Other
visitors share that load or its error. New flat and void branches use their
generator. Materialized worlds import from a private export. Conversion
runs only on the copy. A failed open requires a fresh host, except in a host
that owns the store alone, which may try again. A session
selects creative flight and damage, environmental cycles, automatic
spawning, block ticks, redstone and fluids. Redstone requires block ticks.
Select a new profile between sessions. Changing one project's settings
leaves other engines running with their own settings.

Call `Project::evict_idle` periodically with the host's monotonic clock.
Online players, visit handles, pending edits and queued commits all hold
the engine. The first idle poll starts the grace period. After expiry the
host drains the engine and checks the generation and digest of its complete
player and chunk checkpoint. Only a verified checkpoint advances the
branch. The catalog keeps terrain and gameplay metadata. Player files are
private to the session. On failed publication the writer stays fenced and
the host retains the checkpoint for explicit recovery.

The [session tests](../../crates/atoll-build/src/tests.rs) use a private
loopback server. This API is for an embedded host with access to the
catalog. `atoll up` is one: it hosts the projects of its network in its own
process, routes `/build open` to them and offers the edits as operations. See
[How builders reach it](build-edits.md#how-builders-reach-it). A deployed Build
instance on a node has no project provider. Studio has no page for builds yet.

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
and [stationary-player test](../../crates/atoll-testkit/tests/all/distros.rs).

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

## Step 24 join bursts

The [paired probe](../../crates/atoll-server/tests/support/lobby_load.rs) runs
the default all-in-one executable with `--distro lobby`. To compare two
versions, supply the path to an earlier executable you built with the same
settings. Omit the variable to measure just this version.

These historical measurements compare earlier, unpublished builds. The step
23 baseline dates from 20 December 2026. Both builds used rustc 1.100.1,
unoptimized with line tables, on a
shared arm64 macOS 27.2.1 machine. Other builds ran on the same host.

```sh
ATOLL_LOBBY_BASELINE=./baseline-server cargo test -p atoll-server --test distros lobby_join_bursts -- --ignored --nocapture --test-threads=1
```

The probe saves a flat world with an 11-by-11 chunk area requested around spawn,
publishes it through `MapStore::checkpoint_writable` and exports the same
revision to both versions. Each burst gets a fresh process and cold packet
cache. Startup and snapshot verification finish before measurement. The server
uses view 6, simulation 3, offline loopback login and a 250-player limit.
[Testkit clients](../../crates/atoll-wire/src/serverbound.rs) request view 4,
report no known packs and connect from a separate process. The probe launches
up to 50 bots together. At 200 bots it starts four groups 25 ms apart without
waiting for earlier logins to complete. It never retries a failed connection.
The bots remain at spawn and acknowledge terrain while the probe checks
the final player count with a status ping. The operating system can cache files
between runs.

The latency sample starts immediately before each TCP connection and ends in
the [socket reader](../../crates/atoll-testkit/src/session.rs) at the first
chunk-batch finish. This includes configuration but excludes any client GPU
work. The probe pools per-bot samples and uses nearest-rank percentiles. Ten
single-client runs make the single-client p99 the slowest observed join.
Three bursts each supply 150 samples at 50 bots and 600 at 200 bots.

CPU is the server process's accumulated CPU time from just before launching
the burst until all bots have received their initial position and first batch,
divided by the total number of joins. A second reading includes two additional
seconds of terrain delivery and ticking. Idle RSS is sampled one second after
readiness. Loaded RSS is sampled with the second CPU reading. Both are means
across launches. The per-player estimate divides the increase by the number
of bots, so it includes shared terrain and packet allocations.

### Published map results

The complete step 24 run without a baseline kept every bot online at the
population check in all 16 launches. The CPU columns give milliseconds per
join, first through the initial position and batch, then through the extra
two seconds. Memory columns are in MiB.

| Bots | Median (ms) | p99 (ms) | CPU | CPU incl. 2 s | Idle RSS | Loaded RSS | RSS increase per bot |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 8.08 | 8.57 | 4.60 | 37.60 | 47.02 | 60.01 | 12.986 |
| 50 | 89.09 | 97.53 | 1.73 | 3.23 | 47.01 | 83.59 | 0.732 |
| 200 | 294.38 | 422.27 | 4.15 | 6.26 | 47.04 | 157.63 | 0.553 |

The first paired run produced the following results on the same fixture
recipe. Step 23 reset a connection during login in the first 200-bot burst.
A repeat failed at the same point. The paired test stops on the first failure,
so neither run yielded a complete 200-bot comparison on the exported map.

| Step | Bots | Median (ms) | p99 (ms) | CPU | CPU incl. 2 s | Idle RSS | Loaded RSS | RSS increase per bot |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 23 | 1 | 34.18 | 307.23 | 25.90 | 141.20 | 45.15 | 81.10 | 35.950 |
| 24 | 1 | 17.38 | 31.15 | 8.90 | 66.90 | 47.09 | 61.01 | 13.916 |
| 23 | 50 | 245.68 | 348.92 | 30.93 | 58.93 | 45.13 | 174.96 | 2.597 |
| 24 | 50 | 89.27 | 96.38 | 1.65 | 3.25 | 47.02 | 84.39 | 0.747 |

At 50 bots the first pair spent about 95% less CPU per join through the
initial batch and used 52% less loaded RSS. Idle RSS increased by 1.89 MiB.
Wall time varied considerably under concurrent builds. In the second pair
the 50-bot medians were 372.81 ms and 247.04 ms respectively, with 49.23
and 3.02 ms CPU per join.

### Additional stress runs

An earlier stress variant launched all 200 sockets in a single scheduling
turn. Two paired attempts ended in a connection reset during the 200-bot
stage. The initial probe did not identify which version was serving the
failed connection. A separate step 24 run of that unpaced variant completed
three 200-bot bursts with all players online at the check. It measured
525.27 ms median, 884.83 ms p99, 5.00 ms CPU per join and 161.48 MiB loaded
RSS. Keep these observations separate from the paced comparison.

For a direct 200-player comparison, a smaller fixture used the native
checkpoint directory before catalog publication, requested just the central
five-by-five chunks and allowed the empty terrain policy outside that area.
The earlier probe ran a single unpaced burst at each size against both
executables. It used the same first-batch timing and two-second RSS sampling.
The single-client row has one observation per executable.

| Step | Bots | Median (ms) | p99 (ms) | CPU ms per join | Idle RSS (MiB) | Loaded RSS (MiB) | Increase per bot (MiB) |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 23 | 1 | 83.82 | 83.82 | 35.00 | 45.25 | 71.27 | 26.016 |
| 24 | 1 | 115.20 | 115.20 | 23.00 | 47.19 | 60.69 | 13.500 |
| 23 | 50 | 550.27 | 870.77 | 48.02 | 45.17 | 161.53 | 2.327 |
| 24 | 50 | 227.81 | 245.52 | 3.26 | 47.11 | 60.91 | 0.276 |
| 23 | 200 | 2,123.55 | 3,651.36 | 55.84 | 45.31 | 439.44 | 1.971 |
| 24 | 200 | 1,779.97 | 1,971.70 | 5.93 | 47.20 | 160.95 | 0.569 |

On this smaller fixture, 200-bot CPU per join fell by 89% and loaded RSS
by 63%. The isolated single join took longer on step 24. These short burst
observations exclude online authentication, real client rendering and
sustained gameplay. [Benchmarks per distro](benchmarks.md#server-distros) has
optimized Linux runs with 100 bots. They are short: only [a whole network](benchmarks.md#thirty-minutes)
ran for 30 minutes, no distro on its own.

## Step 34 proxy lobby joins

Run the [ordinary lobby](../../crates/atoll-testkit/tests/all/proxy/lobby_burst.rs)
and [cached pack](../../crates/atoll-testkit/tests/all/proxy/pack_benchmark.rs)
probes serially.

```sh
cargo test -p atoll-testkit --test all lobby_ -- --ignored --nocapture --test-threads=1
```

Each trial starts a fresh forwarded lobby and proxy on loopback with offline
authentication, a 256-byte compression threshold and four Tokio workers.
The bots share the test process. One 50-bot burst warms the shared chunk
cache. Eight more bursts start 50 connections together each time. Latency
runs from the TCP connect attempt through the first chunk-batch finish.
The probe checks each player's presence in the destination and checks chunk
cache hits before accepting a burst. It prints nearest-rank percentiles over
the 400 timed joins. Compare the median of each percentile across five trials.

The cached case uses a published required base and an immediate successful
application report. Each bot's offer must match the published URL and SHA-1
and its UUID must match the lobby's active gate. This measures proxy and
server work. It excludes user confirmation, ZIP transfer and client rendering.
The [delivery tests](../../crates/atoll-testkit/tests/all/proxy/packs.rs) check
the actual ZIP over HTTP separately.

For a pre-delivery baseline, copy just `lobby_burst.rs` to the same test
directory in a source snapshot of the comparison revision and include it
from `crates/atoll-testkit/tests/all/proxy.rs` with
`#[path = "proxy/lobby_burst.rs"] mod lobby_burst;`. Use the same command,
which then selects only the ordinary lobby.

### Historical measurements with and without pack delivery

The control was an unpublished build from 20 December 2026 with the ordinary
probe added. Each control trial ran in its own test process. The build with
pack delivery ran five fresh lobbies per setting in one process. Its first
pass included the other proxy tests, serialized on one test thread. These are medians of the five trial
percentiles, in milliseconds. The last column gives the range of trial p50s.

| Probe | p50 | p95 | p99 | p50 range |
|---|---:|---:|---:|---:|
| Control, ordinary | 130.0 | 171.4 | 186.0 | 126.7–157.0 |
| With delivery support, ordinary, with proxy suite | 172.7 | 365.5 | 397.7 | 152.9–292.8 |
| With delivery support, cached, with proxy suite | 143.9 | 207.0 | 226.1 | 136.7–177.8 |
| With delivery support, ordinary, isolated probes | 316.6 | 490.1 | 511.4 | 304.5–401.1 |
| With delivery support, cached, isolated probes | 317.4 | 474.8 | 499.6 | 300.2–350.3 |

All 10,000 timed joins reached the lobby. In the isolated run, the cached
offer added 0.73 ms to the median and p95 was 15.38 ms lower. The same
build's ordinary median changed by 144 ms between runs. Both runs were
slower than the control. The separate time windows and process lifetimes
leave the cause unresolved. To test for a regression, alternate trials of
two available builds on a machine with stable load.

## Step 23 idle measurements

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
with line tables. Use the results for comparison on this host. Release builds
under load are measured in [Benchmarks per distro](benchmarks.md#server-distros).

### Specialized binaries

The Arena measurement in this table predates the addition of `dynamic-light`
to the specialized binary.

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
