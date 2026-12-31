# Game host

Games run as WebAssembly components inside an arena or a disposable `dev`
server. The
match is the unit of execution: every arena match that has a game owns one
Wasmtime store and one component instance. The design follows
[ADR-0009](../adr/0009-game-authoring.md) and
[gameplay requirements](../requirements/gameplay.md), including GM-003,
GM-004, GM-018, GM-023 and GM-027.

| Part | Location | License |
| --- | --- | --- |
| WIT contract `atoll:game@0.1.0` | `crates/atoll-game-sdk/wit/game.wit` | permissive |
| Guest bindings | `crates/atoll-game-sdk` | permissive, depends only on `wit-bindgen` |
| Host | `crates/atoll-game-host` | GPL, no Pumpkin dependency |
| Match inputs, actions and read-only world interface | `crates/atoll-types/src/play.rs` | permissive |
| Engine actions | `crates/atoll-pumpkin/src/tick/matches.rs` and `crates/atoll-pumpkin/src/arena/` | GPL |
| Arena driver | `crates/atoll-server/src/games.rs` | GPL |

## Contract

The world `game` exports `callbacks`: `match-created`, `round-started`,
`player-joined`, `player-left`, `tick`, `on-event` (timer and signal events)
and `round-ended`. It imports `host` (`finish-round`, `log`) and one interface
per action group. The original groups are `messages`, `teleport`, `blocks`, `timers`, `scores`,
`positions`, `kits`, `stats`, `results`, `figures` and `secrets`. `figures` shows and
removes [NPCs and holograms](hud-menu-runtime.md#npcs-holograms-and-dialogues)
of the release in the world of the match. `positions` answers a player's
position at the start of the current tick from the roster the arena driver
reads at the tick boundary.
Players are match-scoped `u32` handles issued on join and never reused within
the match, so a guest cannot name a player of another match, and a handle of
a player who left answers `invalid-handle`.

The SDK uses the extended world `interactive-game`. It includes `game` and
exports `events.on-input` separately. The host binds the original callbacks
first and loads the typed input function only when the component exports
it and the manifest grants `events`. An original component needs no rebuild,
even with that grant. The frozen contract in the SDK's `examples/legacy`
directory exercises this case. See the [author guide](../guide/game-rules.md#give-players-something-to-do)
for the Rust calls and a playable example.

## Builds and capabilities

A build is a component plus a `GameManifest`: game ID, version label,
requested capabilities, immutable settings and reload policy. Its identity is
the BLAKE3 digest of the component bytes. `GameHost::load` rejects a build
before play when:

- the manifest is malformed, or requests a capability the `HostPolicy` does
  not permit,
- the component imports a capability interface the policy does not permit,
  an `atoll:game` version other than `0.1.x`, or any interface outside
  `atoll:game` and WASI `cli`, `clocks`, `io` and `random`
  (filesystem, sockets and HTTP are rejected as ambient access),
- the component does not export the `callbacks` interface with matching types.

`GameHost::activate` also instantiates the build in a throwaway store and
delivers a probe `match-created`. On a managed arena this probe can already
read the live secrets granted to the component, before activation succeeds.
A failure keeps the previous build active. It cannot undo a credential read.

Every host call is counted and checked against the match's grant, which is
the manifest's capability set. A call to a capability the manifest did not
request answers `denied` and records a `Refusal`. The match keeps running.
Push plans and the CLI name imports left ungranted, even if a game never
uses them. The match log contains guest messages, denied grants and up
to eight distinct delivery failures per boundary. `game check` puts these
in the timeline. An operator can request the live ring of 256 lines with
`game log <match>` through the server console.

The WASI context has no preopens, arguments, environment, network or host
stdio. Its random seed comes from the match seed and its clocks advance
only with match ticks. The wall clock starts at the Unix epoch and advances
50 milliseconds per tick. The SDK reads it when a guest starts so a reload
can start a countdown before the first tick callback.

The `secrets.read` import requires the `secrets` capability and a name in
both the game manifest and the server template. The host resolves the
name in the managed server's in-memory startup values. Other requests
answer `denied` without identifying which grant was missing. A game reload
uses the replacement's own manifest and the same server snapshot. Control
refuses a replacement that asks for a name which neither the template grants
nor the deployed build already requested.
Offline checks, development build validation and the game test suite run
without deployment credentials. Bots playing on a managed arena exercise
that arena's live build and grants.

The host rejects or masks direct echoes of values read by the guest in
messages, logs, errors and results. A game can still encode a value in
other output. Only [grant credentials](../guide/game-rules.md#give-a-game-a-service-secret)
to trusted components.

## Budgets

| Limit | Default | On overrun |
| --- | --- | --- |
| Fuel per callback | 20,000,000 | An overrun stops the guest with `FuelExhausted` |
| Fuel per match step | 80,000,000 | Defer inputs and due timers before starting them when the reserve is low |
| Linear memory | 64 MiB | Match ends: `MemoryLimit` |
| Table elements | 20,000 | Growth refused |
| Host calls per callback | 256 | Call answers `limit-exceeded` |
| Effects per callback | 64 | Call answers `limit-exceeded` |
| Message or log line | 256 bytes | Message refused, log line truncated |
| Pending timers | 64 | Call answers `limit-exceeded` |
| Retained log lines | 256 | Copy a bounded prefix and drop the oldest line |
| Score entries per match | 4,096 | Refuse new player and objective pairs until a player leaves |

A step has four times the callback fuel allowance. Instantiation, joins,
departures, inputs, signals, the tick, timers and replacement callbacks all
spend actual fuel from that allowance. A candidate may use only the fuel
left after reserving two full callbacks for the continuing guest's tick
and a possible round end. A failed replay still spends the fuel it used.
The driver replenishes fuel after the step.
Each callback gets at most the smaller of the remaining fuel and its own
limit. A due timer waits for enough fuel for its callback and a
possible round end. A callback that exhausts its allowance still traps.

Interactive calls also spend a separate allowance for each group in each
match. The first number below applies to one callback, the second across
callbacks at the same guest tick number. The counters reset when the
guest clock advances or the host pauses that clock to drain accepted
inputs. A refused call queues nothing. Cleanup can still run when a guest
has used up the allowance.

| Grant | Callback / tick | Work counted |
| --- | --- | --- |
| `sounds` | 64 / 128 | Play or stop by event and mixer channel |
| `screen` | 64 / 128 | Title, action bar or one of four boss bars |
| `particles` | 128 / 256 | Individual dust samples, at most 32 per call |
| `condition` | 64 / 128 | Status, health, heal, velocity or movement lock |
| `visibility` | 64 / 128 | Body visibility or a viewer's outline |
| `combat` | 64 / 128 | Side assignment, damage rules, required weapons or lethal interception |
| `events` | 1 / 16 | One callback per input, including each half of a lethal pair |
| `watching` | 64 / 128 | Change spectator state or revive at a point |
| `world-view` | 64 / 128 | One per look, block, name, footing, motion or arrow query. Eight per free path. One for a ray plus one per started eight blocks. |
| `items` | 64 / 128 | Slot lock or item cooldown, at most 41 active cooldown names per player |
| `props` | 64 / 128 | Show, glide or remove a display in one of 32 slots |
| `rules` | 8 / 16 | Restriction set, fixed sky or lightning flash, at least 20 ticks between flashes |

`line-clear` checks the same cells in both directions. It starts at the
lexicographically smaller endpoint (x, y, z) and crosses simultaneous
block faces in x, y, z order. A block touched only at an edge can obstruct
the view.

The original interfaces share the callback's 64 effects. At each guest tick
the host allows 4,096 message deliveries, 256 teleports, 256 block writes,
256 kit requests and 64 figure changes. Only the last complete kit for each
player in a delivery batch reaches the engine. A score update can replace
an existing entry at capacity. Leaving frees that player's entries.

The host checks a 1,024-unit estimate for sound, screen, dust, visibility,
watching and prop calls against the roster it knows. A broadcast counts at
least one recipient. A title or picture costs three units per viewer, a boss bar two, a
particle line one per sample and a visibility or watcher change eight.
A prop costs two units per viewer to show and one to move or remove.
Replacing a prop also counts the old audience.

The arena renews its 1,024-unit allowance once per match per engine tick,
even on a plain map with no game driver. It counts the audience at
delivery, including late arrivals. Public prop pairing and
pack refresh draw from this same limit. A pair of spawn and metadata
packets waits for room for both. A broad sound stop counts matching voices.
A boss bar update can cost three units. Messages, teleports, equipment,
player changes, fixed sky, lightning and figure switches also use this
allowance. Figure switches have a second ceiling of 64 per boundary.
These are work estimates. Inventory sync, tracking and block notifications
can produce more packets. Cleanup, including releasing an intercepted
player, can proceed even when the allowance is gone.

Global body visibility changes leave 128 units for later player changes
in the batch. At capture the arena retries deferred kits, health, statuses
and global visibility before pairing displays. Only the latest request for
each change on the same connection survives, and ending the round cancels
it. Other calls can pass host validation and still be dropped at delivery.

A trap, exhausted fuel or a memory overrun ends only that match. The host
drops the instance, clears the roster and timers and keeps the `EndReason`
(`FuelExhausted`, `MemoryLimit`, `Trap` with a bounded diagnostic, or
`Closed`). Other matches in the same process keep running. A managed server
closes the arena slot of a match whose guest stops during a round, and the
proxy sends its players on. On a development server the slot stays, so that
another build can replace the game. Fuel counts work in the component.
It does not set a deadline for the host's own work.

## Effects and the tick

Writes validate arguments and handles and queue typed effects in call order.
The host resolves both the subject and any named viewer. `Present` carries
screen, audio, particle, prop and environment requests. `Player` carries player
actions and damage rules. Only the host can enqueue `RoundEnded` and `Clear`.
`MatchGames::spawn` repeats the following steps.

1. submits one command to the pre-tick queue. At the next tick boundary it
   applies the effects of the previous step, using `TickContext` actions that
   only reach the world that produced them, and reads each match's players and inputs.
   The roster and its effects carry the completed reset count. A reset
   discards stale batches, even when the match number stays the same.
   The world, count and actions come from one lookup under the arena lock.
   A game attached after the driver listed its matches keeps its setup
   until the first sample. A queued batch with no matching world at
   delivery is dropped. A stopped game still releases its players.
2. on a blocking worker, delivers `player-left` and `player-joined` for the
   roster difference, then the active round's inputs, `tick` and due timers in due-tick and
   insertion order, and keeps the effects for the next step.

The engine never calls a guest on its tick thread. The driver runs guests
in sequence under one games lock. A slow guest can still delay other
matches and control requests. Games keep up with the engine only when all
the work fits into a tick. Scores stay in the host.

A world swap invalidates outstanding samples immediately. The host stages
round records during a sampled step and during a provisional start. It
publishes a winner only after the world check and a successful start. A
rejected round keeps its number and an aborted record. If the map and
guest survive, the host restores the timers from before the start. Timer
IDs already issued stay spent. A refusal before the start callback leaves
setup intact. A trap releases claims from earlier joins on that map.
Round end, a replacement and a stopped guest revoke outstanding batches.
A new start retires pending closing cues. Welcome messages and kits queued
between rounds have a separate lifetime and survive the start.

The driver drops a Java connection from the roster when it leaves Play,
even if the world still holds the body. It removes all departures from the
sample before calling the first `player-left` and waits for the remaining
departure callbacks before settling. With `results.commit`, an unsealed
result is withdrawn if its winner or a first-place finisher leaves.
For the rest of that sample, a departed player's name can identify a
winner only if it matches exactly one current roster member.
An explicit team win survives a departure. The host removes the departing
player's placement. When the same account returns, the old connection's
cleanup cannot clear the new connection's claims.

### Input, damage and departure

The world owns a 16 by 16 table of directional damage permissions. An
unassigned player is on side zero. Initially every pair is allowed. During
a hit the engine reads this table and the active player states locally.
A player on a nonzero side cannot push or be pushed by contact while side
zero and every assigned side are barred from hurting that player. The
arena sends the same collision rule to Java clients and restores prior
scoreboard membership when the protection ends.

The guest sees accepted hits afterwards, with the damage and the attacker's
handle when available. An item event uses the actual inventory slot and
item. Only the main hand reports a block click. The ordinary queue holds 64
pending inputs per match and at most eight per producer. A hit counts
against its attacker, or the victim for environmental damage. A hit can
replace a click when either limit is reached. A quieter player can displace
the busiest player's newest click when their counts differ by at least two.
Other excess inputs are dropped.

The host accepts up to 16 inputs per batch. It leaves the next batch in
the engine while a previous one is deferred. Before starting an input it
checks for enough fuel for two callbacks and the tick. A confirmed adjacent
`Hit` and `Down` for one victim are admitted together. When a batch fills,
hits and deaths go ahead of clicks and keep their order. The guest clock
and timers wait until combat has drained. A down discards any earlier
clicks it overtook from the victim.

The host resolves pending combat against the original connections before
delivering departures. A replacement gets none of the old player's private
effects. Departing players lose their queued clicks. An attacker who has
started watching gets no kill credit. A trap, abort or world change can
still interrupt delivery.

The engine reserves space for deaths.
A normal lethal hit is confirmed after the totem check. If the hit was
already delivered, only the confirmed `Down` follows.

Arenas disable the death screen. Cleanup requests a respawn for anyone
still dead. A connection has one in-flight request. The server pins the
destination chunk, rechecks membership before re-tracking the player and
retries a missing chunk at a later game boundary. Once the client loads,
the last waiting kit and start teleport draw from the delivery allowance
before prop catch-up. They wait for room for both, then the kit goes first.
A revoked round or departing connection loses both. The guest cannot heal
or seat a dead player. Active slot locks protect equipment through respawn.

With `combat.require-weapon`, only a player holding the named item in the
main hand can hurt another player or advance the swing counter. The engine
checks the selected stack when the attack happens. A released item has its
own ID, distinct from its vanilla carrier. Passing `none` clears the rule.

Interception requires `combat`, `watching` and an active `events` export.
The engine closes the inventory and keeps the victim alive and unable to
move or act. It samples intercepted bodies by account and entity ID. The
host starts a 100-tick deadline on the first such sample. After the tick
and the timers that fit at the deadline, it asks the arena to move any
unanswered player to the watchers and records this in the game log.
A successful decision, release or change of connection cancels the
deadline. The hotbar selection is resynchronised
when control returns. A movement lock allows rotation and corrects only
displacement, preserving the Java client's latest view.

Watchers are absent from ordinary players' tracking and tab lists. They
cannot interact, deal or receive damage, or score. A live return request
queues a change. The host keeps blocking input and scoring until the arena
confirms the return. A refused exit retries before new guest traffic on
later steps. A new role request, departure or cleanup can cancel the retry.
Virtual matches apply the return immediately.

A voluntary watcher normally returns to their saved pose. If an operator
has changed the player's mode, the game no longer owns their position.
An eliminated player normally returns to world spawn at full health.
A direct revive sets the destination. Returning to spawn or reviving
resets motion, fall distance, fire and frost. An upward game push resets
the flight counter. `condition.leap` adds fall protection for that landing.
The engine allows 40 ticks for takeoff. Protection lasts through the
descent and leaves other damage unchanged.
For Java movement the flight check compares the final accepted height
with the height before the first move of the tick. A net descent greater
than 1/32 block clears the floating count. Exactly 1/32 still counts as
floating when the other flight checks apply.

Hiding a player leaves their tab entry intact. The same viewer check gates
tracking, body sounds and player damage. Projectiles including thrown items
and fishing hooks skip protected targets. A hook checks again before a pull.
An arena shot binds to the shooter's world and connection, even across a
chunk unload. A bounce keeps that identity. A deflection or explosion that
changes the shooter transfers the whole identity. A departed shooter's
pearl cannot teleport a returning player.
A mace checks each bystander before pushing them. Unrelated world sounds
still play.

Clicks and combat events carry the captured connection identities. The
driver drops events for replaced victims or users and clears a departed
attacker. Private effects check the sampled entity ID on the player used
for delivery. Public cues can include newcomers. The Java queue checks
for configuration before enqueueing arena Play traffic. It cannot retract
a frame already written. Departure releases that connection's claims.
When it receives the round end, the engine restores controls and the
environment and removes props.
Action bars and lightning expire on their own clocks. Titles, boss bars
and sounds have at most 100 more ticks unless replaced. Refreshing a bar or
replaying a sound on the same channel cancels its old deadline. Closing
the match, replacing a build or trapping releases all remaining ownership.
The arena takes the owned state before restoring it, so repeated releases
do nothing. A failed replay keeps the previous instance, roster, timers
and queued effects. The attempt still costs fuel and can leave a diagnostic.
The game borrows the title surface and yields it to a scene. It
has no camera control. On release the latest underlying HUD is visible
again. A cue accepted by the host can still be skipped if a scene owns
the surface, a client leaves or a required release sound or item is unavailable.

### Item display props

A game can replace any of 32 match slots. A private slot binds to one
connection. Public slots are paired with loaded Java clients in that world,
including new arrivals. A client that returns gets the latest destination.
The engine reserves an entity number but never creates a world entity,
hitbox or save record. The figure writer sends a spawn and rig metadata.
A glide sends one metadata packet with translation from the original
anchor, rotation and a 0–59 tick interpolation window. The client animates
the motion. The anchor stays put, so the same packet carries the block and
sky light at the destination for a display using local light. Translation
uses client floats, so use a new show to re-anchor a display after very
long journeys.

Release items use the inventory's pack check and placeholder. The engine
resolves the replacement before removing an old display. A missing new
item leaves the old slot intact. If an active item's own definition
disappears on release change, the display retires. The next sample
reconciles the host's slots with the engine. Catch-up and refresh can
wait for a later boundary. Departure removes private slots and the
connection's public pairings. A reset retires the old presentation.
Virtual bots check the shape of a content ID without a live release.
Virtual bots and live probes keep visible item IDs and targets by slot for
`see_prop`. A position check compares the commanded destination to within
0.001 blocks per axis.

### Terrain and environment

The vanilla registry resolves block states during activation, before any
world is available. Omitted properties keep their defaults. A live block
query reads only loaded chunks of the current world, without keeping the
world alive or causing a load. An unavailable block answers
`invalid-argument`. A path query sweeps a standing player's 0.6 by 1.8
block body in steps of at most a quarter block, up to 32 blocks. Any
collision shape occupies its entire block for this check. Unknown terrain
stops the path. This query does not reserve a destination or test for
support below it. `world-view.can-stand` checks loaded ground, hazards
and headroom using collision shapes. Sight rays use the shapes too, so
the gap in an open doorway is clear even when its panel blocks a ray.

Arena worlds already freeze the day and weather cycles. The game can now
select the time and weather and send a two-tick visual lightning bolt
without fire or damage. Existing world rules cover natural regeneration,
keeping inventory and several kinds of drops. The arena also gates new
dropped items, hunger, breaking and placing per world. Building restrictions
cover item frames, paintings and armour stands, including damage from player
projectiles. Placement restrictions also cover boats and rafts. A locked
hand cannot transfer a stack into a frame or stand. Suspending hunger
keeps the existing food level. Cleanup restores the previous rule values
and sky.

When a live round forbids both breaking and placing, the arena records
original block states before changes by the guest or players. It can hold
512 changed cells at once. It refuses further new cells until one is
restored. Cleanup and live replacement restore these states. Unloaded
cells wait for their chunks to return. Block entity data is outside this
record.

## Progress and results

`stats` and `results` record validated state in the match; `kits` also
queues an engine effect:

- `kits.equip` replaces a player's loadout (`GameMatch::loadout`) and queues
  `Effect::Equip`, which the arena driver applies with
  `TickContext::equip_in_match`. It clears the inventory, the cursor and the
  personal crafting grid. Items stored in external containers stay there.
  The kit stacks are set (slots 0 to 35 main, 36 to 39 armor, 40 offhand) and the
  inventory is sent to the client. Slots are distinct, with namespaced item
  IDs and stacks of 1 to 99. A player's loadout is released when they leave
  or the match ends. The arena puts back the inventory, armour, offhand
  and selected slot it saved before the first kit. Screen items return as
  they would on closing the screen.
- `stats.add-stat` adds to a player's statistic and returns the match total.
  It accepts changes from round start through the `round-ended` callback.
  Between rounds it returns `invalid-argument` and leaves both totals unchanged.
  A round changes at most 768 statistics, counted by player and name.
- During a round, `stats.rounds-since-stat` looks up a current player's
  most recent positive change to a named statistic. Zero means the previous
  round. A missing value means no increase in the available history.
  At round start, the host snapshots up to 16 rounds of the same game
  from its last 64 finished rounds with statistics. Aborts and delivery
  retries do not count. The history stays in memory on that host and
  starts empty after a restart. Hosts without a progress sink, including
  offline replays, have no history.
- `results.commit` and `results.commit-team` share one result per active
  round, with at most 256 placements of current players. The first binds a
  winning name to a unique matching player. The second requires a team
  label and never assigns the victory to a player by name.
- When a game cannot start, it can commit `Outcome::failed_start()` and
  finish the round. The SDK reserves the exact draw summary
  `Could not start. Return players to the queue.` with no placements or
  statistics for this request. If the roster has fallen below the room
  minimum, Control tries to requeue the remaining players under current
  admission and capacity limits. Finishing without a result ends the
  round normally.

When a round ends (finished, aborted by the host, at close, or by a trap)
the host seals one immutable `RoundRecord` with the match, game, build
digest, round, outcome, the committed result (none on abort) and the
round's statistic changes. It goes to the `ProgressSink` set with
`GameHost::with_progress`. A refused record stays in order for `GameMatch::retry_settlement` or the next
round end. Without a sink, records wait for `take_unsettled`. At 128 waiting
records the host pauses new rounds until there is room. Open rounds can still
finish. A server that has 128 results waiting for its disk also refuses the
game of a new match, and the queue names this group's game as unavailable. At
shutdown the server tries to save the results every second until shortly
before the monitor ends it. `RoundRecord::key` names the round within one process. A shared sink
adds the process to the key. Guests never reach storage.

The guest side lives in the [SDK's standard library](../../crates/atoll-game-sdk/README.md#standard-library):
the `Game` trait and `export_game!`, teams, kits, objectives, cooldowns and
countdowns, and progress.

`Teams::balance` places the largest parties first. If a party cannot fit,
the SDK tries other assignments for up to 16 incoming players and 16 teams.
Above either limit it can report overflow even when a different arrangement
would fit everyone. An unsuccessful search keeps the first pass's assignments.

Keep team totals within the `i32` range at every addition. `Objective::team_total`
clamps each sum, so large scores can cause a false tie or distort later penalties.

## Hot reload

`GameHost::activate` with a new build of the same game takes effect at the
next safe point:

- New matches start on the new build at once.
- A running match finishes on its pinned build (`ReloadPolicy::NextMatch`,
  the default), or switches at its next round end if the new build's manifest
  says `ReloadPolicy::BetweenRounds`. The switch creates a new store and
  instance, delivers `match-created` and replays the roster with the same
  handles. Timers of the old instance are dropped; scores and the log stay
  with the match. If the new instance fails, the match stays on its build.

The server process never restarts for a reload.

### Development sessions

`game.reload` queues one generation-bound change through the node link. A
game key selects the build from `game.build.push` along with its settings.
If necessary, the same transaction publishes the corresponding template
revision without rolling the group. This pins the bytes for collection and
lets the node report results for the new build. A revision number instead
selects an existing pair of pins on the same template. The world and runtime
must stay compatible. See [Try a build](../guide/game-rules.md#try-a-build-without-restarting-the-server).

The node fetches the two command pins through `node.artifact` into the
generation's private directory as `game-reload.wasm` and `game-reload.json`.
Both the node and server verify each digest
and bound the component to 8 MiB and its manifest to 1 MiB. The server
compiles the replacement outside the roster lock. It tries a player join,
round start, tick and round end without forwarding effects or results.
The development queue selects the current default. An explicit digest in
`arena.match.game` continues to select that exact build. Running matches
remain pinned even if the replacement manifest requests a between-round swap.

With an explicit `match_id`, control requires destructive confirmation
and refuses allocator-owned rounds. After staging, the server rechecks the
running round, guest digest, reset count and number of players. It instantiates
the candidate on a copy of the match data and replays its roster. It starts
a new round and handles any immediate finish. A failure during these callbacks leaves
both the old guest and the default for new matches intact. Only after success
does the host seal the old round as aborted and switch guests. The world,
players, handles and host clock survive. No guest memory or timers migrate.
The scenes that play in that match end.
Check the sequence, acceptance and active digest in `runtime.dev` of
`instance.list`. The override ends with the server process.

A content release for the same process has its own offer, `reload.json`, and
its own acknowledgement. Both can travel in one reply of the monitor, and
neither waits for the other. A server with match slots gets no live content.
There a release starts a replacement, and `game.reload` refuses the server
that is being replaced.

## Arena integration

`MatchGames` maps arena match IDs to game matches. `attach` runs the active
build of a game in a match, `start_round`, `end_round` and `signal` forward
the arena lifecycle, and `detach` closes the game with the arena match. The
arena opens the replacement world before ending the old round. A failed
reset leaves the round running. A successful swap aborts an unfinished round
once and releases the old roster before the next world receives a tick.
A queued replacement waits for the new world view. It receives fresh
joins on that map. The server keeps the final log of each of the last
16 detached matches in memory for `game log <match>`.

The managed arena runtime (`crates/atoll-server/src/runtime.rs`) loads every
`<name>.wasm` with its `<name>.json` manifest from `games/` under the instance
data directory at startup. An arena or disposable development server with at
least one valid staged build creates the Wasmtime engine and the per-tick
driver. When a template requires a game, startup fails before the server
advertises seats if no build was loaded. Servers without a game pin can
start without a game host. The runtime forwards `start`, `reset` and `close` commands
to `MatchGames`. The control plane assigns a build to one match with the
`arena.match.game` operation (`network.scale`): it checks that the component
digest is in the blob store and queues `ArenaAction::Game`. The server
resolves the digest among loaded builds. A match without a game starts it at
once; a running game switches at its next safe point (`GameMatch::assign`),
whatever the build's reload policy. A game assigned after the previous one
ended continues its round number, so result keys never repeat in a match.

A rollout first retires a replica so active matches can finish on the old
revision. A drain closes admission and keeps ticking games until the players
leave or the configured grace period ends. The server then aborts each
unfinished round once and flushes results before acknowledging shutdown.
A failed flush fails the save. The monitor still owns the hard stop deadline.

## Delivery and durable results

A template pins a game with two content-addressed manifest fields:
`manifest.game` (the component) and `manifest.game_manifest` (its JSON
`GameManifest`). Both are direct pins, so control verifies them in the blob
store when the revision is published and before each generation opens, and
the node fetches and verifies them like every other pin. While preparing an
attempt the node stages them as `<digest>.wasm` and `<digest>.json` in the
instance's `data/games`, replacing what an earlier generation staged; a
revision without a game removes the directory. The arena loads every staged
build at startup and fails the start if one is rejected, so a generation
never opens without the game it was assigned. `arena.match.game` runs the
build in a match by its digest.

The arena owns a queue across all matches. A blocking worker writes files
without holding the match lock. Replacing or closing a game leaves
its sealed records in that queue. A storage failure logs a warning and the
driver retries even with no matches. At 128 waiting records the arena pauses
new rounds across the server. Records wait in memory until the file and
directory are synced. A crash before that point can lose them.

`ResultFiles` writes each sealed round to a temporary file, syncs it and
renames it into the instance's `data/results`. The node agent submits them with
`node.results` (reporting grant), one report per instance and tick with up to
32 records and 176 KiB, and deletes each file once control stored it. If
control refuses a report as invalid, the node submits its records one at a
time and moves a record that is refused alone to `data/refused` with an error
in its log. A backup can capture a round from an arena created after the
store snapshot. If the restored node has no matching assignment, control
refuses that round as invalid. Other errors keep the files for the next
tick. The remaining instances still report. The arena seals its instance ID and
generation into the record key, because match numbers start again in every
server process. Control stores every record once under its key
(`control.game_results`), so a resubmission after a lost response or a crash
stores nothing new. A changed record under a stored key is refused. Control
checks the generation, slot, assigned component, game name and version.
For queued matches it records the confirmed roster when sending Start.
On direct arenas the operator's `game place` and `game start` commands
authorize the roster. Control cannot independently verify attendance there.
Pending results need that start history. After an upgrade, the queue can
rebuild a missing start record from a running round. The node retries
delivery while the matching lease is active. Without that roster, control
cannot accept the round. Files already in `data/refused` stay there.

`game.results.list` scans the network's results and returns up to 256 records,
newest first, with group, instance and generation. You can filter by group
or game. `game.results.best` reads each player's
best round total of one statistic of a game over every stored round that
finished (never an aborted one), lowest first by default or highest with `order = highest`; the parkour example
records its run times this way (`best_ticks`). Both need `players.read`,
because they return player IDs with places and statistics. Like every player
grant it counts only in the exact network scope, not installation-wide.
Delegated tokens, agent tokens among them, cannot read results at all, because
player grants are removed from every delegated credential. Because the records
live in control, a best time survives restarts of the arena that played it.
The [game_results policy](privacy.md#game-results) limits how long results
and starts are kept. Control removes erased contributions from delayed reports.

The lobby parkour runs as a game on an arena match, not on the lobby: the
game host and its driver require an arena configuration, which owns matches,
rosters and per-match worlds; a lobby has none of these. A parkour arena
match holds up to 21 players, each on their own timed run. A finished run
costs three effects and the host allows 64 per callback, so more players could
lose teleports and messages when many act in the same tick. A player who joins
a full course is told so and takes the next free place. Set the arena's
players per match to at most 21.

A queue plays the game its arena group's template pins. When a match lease
of a matchmaking room creates a match on an arena whose template revision
has `manifest.game`, the lease sends `ArenaAction::Game` with that build
after the creation acknowledgement and seats nobody until the arena
acknowledged it; then the usual handoff and `ArenaAction::Start` follow, and
the start begins the game's round. A guest that stopped before or during
start leaves the slot ready and the server refuses the command. Storing the
final result closes the leased match even while players are connected. The
proxy then sends them to a lobby, also when they joined by the address of the
mode. Only when no lobby has room do they wait, first in the queue of that
mode and, if it refuses them, in the line for a lobby. If the arena refuses the build, or does
not answer within the room's `prepare_seconds`, the lease records the reason
on its match (`matches[].reason` in `queue.inspect`), closes the match and
returns the tickets with `Preparation`, which the proxy shows as "Game
unavailable. Retrying." The queue tries again; `failures` in `queue.inspect`
keeps the reason per group, with the time it first occurred, until an arena
of the group runs the game. A game pinned by a template whose group is not an
arena never gets a match and is reported the same way. The server logs why it
refused a command.

`game.scaffold`, `game.build.push` and `game.deploy` do steps 1 to 3 below
for a game made from a template. See
[Make a game](../guide/make-a-game.md) and [Trials](#trials).

The following steps describe the queue and template contracts. They assume
the server files are already available. Remote node enrollment is experimental.
No operation publishes a remote server's executable and configuration.

1. Put the component, its `GameManifest` JSON and the arena's server
   configuration (TOML) into the control blob store. Only the `game.*`
   operations put a component there.
2. `template.create`, then `template.publish` with `distro = "arena"`,
   `game`, `game_manifest` and `capacity.matches` of at least 1. A `game`
   without `game_manifest` publishes for an arena, but its server fails
   startup because the node cannot stage the pair. The configuration needs
   `[server.arena]` and
   `[server.forwarding]`. A remote node reads the proxy's forwarding key from
   `forwarding.secret` in the instance's data directory.
3. `group.create` with `kind = "arena"` and that template revision. A later
   revision reaches the group like any other template change.
4. `queue.settings.set` with a room that maps a public host name to the group
   and has `matchmaking` rules (teams, team size, time limits). Read the
   current revision with `queue.settings.get` first.

Players who join through that host name wait in the proxy. The room names
the group, whose template decides which game runs. The first Ghost House
deployment also creates this room, using a single team. Later deployments
leave the room settings alone.

For a single team, `team_size` is the maximum. Once the room countdown
ends, the allocator selects the largest compatible roster down to the room
minimum. It keeps parties together and uses the actual roster size for
routing and reservations. Multiple teams still need every seat filled.

Operator console lines (`instance.console.send`) control matches of a
managed arena that has no proxy in front: `game place <match> <uuid>...`
places players into a match before they join, and `game start <match>`
starts the match and the next round of its game.

## Trials

`game.test` and `game.build.push` run foreign code through the `GameLab` trait
of `atoll-ops`. Its implementation (`crates/atoll/src/games`) starts the
executable again with the arguments `game-probe <directory>`, one test at a
time. The child gets a temporary directory with the component, the job and an exported
copy of the map. It gets no environment and no path of the installation, and
it ends when the host ends. It is an ordinary process of the same user, not an
operating system sandbox: the boundary against the component is Wasmtime.

| Limit | Value |
| --- | --- |
| One callback | the budget of `HostPolicy`: fuel, memory, calls, effects, timers |
| Simulated round | 250 000 ticks |
| Round on the server | twice the simulated time and a minute, at most 12 minutes |
| Whole test, one component check | 20 minutes, 45 seconds |
| Component | 8 MiB, compiled on one thread |
| Resident memory of the child | 2 GiB, looked at five times a second |
| Output | 1 MiB, of which a report keeps 240 lines of 160 characters |

The child simulates the scenario first, without a server: the objective, the
failure path, and each of them again with the same seed. The effects, the
result and the tick of the end must be equal, and no timer may outlive the
round. Then an arena on a loopback port loads the map and bots play the
objective. Results go to the temporary directory.

Scripts can also use a held item, click a block or hit another bot.
Virtual checks model inventory, watching, hiding, sides, health, cooldowns
and block writes. Empty terrain starts as air, a permitted hit deals one
point and a push or leap moves once. On a real death the input callbacks see zero
health. The bot then respawns before the next tick. An intercepted bot
stays at one health point until the game or the host decides what to do.
These checks exercise the same input export and record the intended
recipients. The live timeline records cues received by the individual Java
clients. Terrain, reach, status effects and the actual damage calculation
depend on the engine.

What ends differs. A callback over its budget ends its match, or gets a refusal
from the call it made. A round ends at its tick limit. The host ends the child
at the limits of time, memory and total output, and the report names the limit.
The objective, failure path and live timelines have room for 100, 60 and
80 entries respectively. Each reserves eight slots for transitions and
eight for the most recent game diagnostics. Longer lines are cut. The host
also ends a child whose job was cancelled, or whose job has not asked for
it for two minutes. If the host
itself is killed, the child ends with it and its temporary directory stays
behind.

The budget counts 64 MiB for each linear memory, and Wasmtime allows a
component several memories, so one match can use more than 64 MiB. A callback
that sleeps or waits traps: waiting uses no fuel, and the clocks of a match
stand still during a callback.

A report belongs to one candidate: the digests of the entries, component, map,
guest manifest and scenario, the launch contract of the runtime, the version of
Atoll, the suite version and the seed. The version includes the executable
digest and, when available, the source revision. If you need a passing
report from an older packaged build that recorded only the revision,
run `game.test` again with the current executable.
`game.publish`, `kraken.release.publish` and `kraken.rollout.schedule` compute
the candidate of every scaffolded game in the release again. A game passes if
the release now active in the target environment has it with the same entries,
or if a kept report for exactly this candidate passed. `game.test` with a
`draft_id` tests a game as that draft would release it, for a restore or for a
change to a kit in another draft.

`game.scaffold` and `game.build.push` approve and publish a map release, and
`game.deploy`, `game.reload` and `game.rollback` start a component. The plan of a token for
any of them waits for the confirmation of a staff session, whose account is
then the reviewer of the map. The same holds for `template.publish` and
`map.template.publish` with a `game` in the manifest, so no token alone brings
a component to a server. A later rollout only moves a group between template
revisions that a person has seen. When a group follows a Kraken environment,
Atoll itself publishes the serving component again with the newer content and
asks nobody. A refused apply stores neither component nor world. A deployment
runs the game as `dev.<key>` and is refused in an environment marked as
production. Control excludes development results from the leaderboard by
the assigning group's kind, regardless of the game's name.

## Not yet covered
- Arbitrary synchronous guest decisions for cancellable actions (GM-005),
  rig events and scoreboard rendering.
- Placement into matches and round starts in a managed arena without the
  proxy use console lines (`game place`, `game start`).
- `game.deploy` turns the Kraken definition of a scaffolded game into the
  settings of its manifest. Locale references are not used, and a game that was
  not scaffolded keeps the settings of its staged manifest.
- Live state migration between builds (GM-009).
