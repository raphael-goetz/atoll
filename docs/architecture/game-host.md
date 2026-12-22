# Game host

Step 91 runs games as WebAssembly components inside the arena server. The
match is the unit of execution: every arena match that has a game owns one
Wasmtime store and one component instance. The design follows
[ADR-0009](../adr/0009-game-authoring.md) and
[GM-001 to GM-017](../requirements/gameplay.md).

| Part | Location | License |
| --- | --- | --- |
| WIT contract `atoll:game@0.1.0` | `crates/atoll-game-sdk/wit/game.wit` | permissive |
| Guest bindings | `crates/atoll-game-sdk` | permissive, depends only on `wit-bindgen` |
| Host | `crates/atoll-game-host` | GPL, no Pumpkin dependency |
| Engine actions | `crates/atoll-pumpkin/src/tick/matches.rs` | GPL |
| Arena driver | `crates/atoll-server/src/games.rs` | GPL |

## Contract

The world `game` exports `callbacks`: `match-created`, `round-started`,
`player-joined`, `player-left`, `tick`, `on-event` (timer and signal events)
and `round-ended`. It imports `host` (`finish-round`, `log`) and one interface
per capability: `messages`, `teleport`, `blocks`, `timers`, `scores`, `kits`,
`stats` and `results`.
Players are match-scoped `u32` handles issued on join and never reused within
the match, so a guest cannot name a player of another match, and a handle of
a player who left answers `invalid-handle`.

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
delivers a probe `match-created`; only then does the build become the active
build of its game. A failure keeps the previous build active.

Every host call is counted and checked against the match's grant, which is
the manifest's capability set. A call to a capability the manifest did not
request answers `denied` and is recorded as a `Refusal`; the match keeps
running. WASI is answered by a closed context: no preopens, arguments,
environment, network or host stdio, a random seed derived from the match
seed, and clocks that advance only with match ticks.

## Budgets

| Limit | Default | On overrun |
| --- | --- | --- |
| Fuel per callback | 20,000,000 | Match ends: `FuelExhausted` |
| Linear memory | 64 MiB | Match ends: `MemoryLimit` |
| Table elements | 20,000 | Growth refused |
| Host calls per callback | 256 | Call answers `limit-exceeded` |
| Effects per callback | 64 | Call answers `limit-exceeded` |
| Message or log line | 256 bytes | Message refused, log line truncated |
| Pending timers | 64 | Call answers `limit-exceeded` |
| Retained log lines | 256 | Oldest dropped |

A trap, exhausted fuel or a memory overrun ends only that match. The host
drops the instance, clears the roster and timers and keeps the `EndReason`
(`FuelExhausted`, `MemoryLimit`, `Trap` with a bounded diagnostic, or
`Closed`). Other matches in the same process keep running. Fuel makes the
budget deterministic, so a replay of the same inputs ends at the same point.

## Effects and the tick

Host calls never touch the engine. They validate arguments and handles and
queue typed effects (`Broadcast`, `Message`, `Teleport`, `SetBlock`, `Score`)
in call order. `MatchGames::step`, run every 50 ms by `MatchGames::spawn`:

1. reads each match's players through the pre-tick command queue,
2. on a blocking worker, delivers `player-left` and `player-joined` for the
   roster difference, then `tick` and the due timers in due-tick and
   insertion order,
3. applies all effects through the queue at the next tick boundary, using
   `TickContext` actions that only reach the named match's world.

Guest code never runs on the engine's tick thread. Scores stay in the host
until scoreboards are rendered.

## Progress and results

`kits`, `stats` and `results` record validated state in the match and queue
no engine effect:

- `kits.equip` replaces a player's loadout (`GameMatch::loadout`). Slots are
  0 to 40, distinct, with namespaced item IDs and stacks of 1 to 99. A
  player's loadout is released when they leave or the match ends.
- `stats.add-stat` adds to a player's statistic and returns the match total.
- `results.commit` accepts one result per round, only while the round runs,
  with placements of current players.

When a round ends (finished, aborted by the host, at close, or by a trap)
the host seals one immutable `RoundRecord`: match, game, build digest, round,
outcome, the committed result (none on abort) and the round's statistic
changes. It goes to the `ProgressSink` set with `GameHost::with_progress`. A
record the sink refuses stays in the match outbox in order, at most 64, until
`GameMatch::retry_settlement` or the next round end succeeds; without a sink
records wait there for `take_unsettled`. `RoundRecord::key` is the
idempotency key for storage. The guest never reaches storage itself.

The guest side lives in the SDK's standard library (`crates/atoll-game-sdk`):
the `Game` trait and `export_game!`, teams, kits, objectives, cooldowns and
countdowns, and progress.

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

## Arena integration

`MatchGames` maps arena match IDs to game matches. `attach` runs the active
build of a game in a match, `start_round`, `end_round` and `signal` forward
the arena lifecycle, and `detach` closes the game with the arena match. The
arena profile can reset a match between rounds: end the round first so the
reset is a safe point.

The managed arena runtime (`crates/atoll-server/src/runtime.rs`) loads every
`<name>.wasm` with its `<name>.json` manifest from `games/` under the instance
data directory at startup. Only an arena with at least one valid staged build
creates the Wasmtime engine and the per-tick driver; lobbies and arenas without
staged builds run no game host code. The runtime forwards `start`, `reset` and `close` commands
to `MatchGames`. The control plane assigns a build to one match with the
`arena.match.game` operation (`network.scale`): it checks that the component
digest is in the blob store and queues `ArenaAction::Game`. The server
resolves the digest among loaded builds. A match without a game starts it at
once; a running game switches at its next safe point (`GameMatch::assign`),
whatever the build's reload policy.

## Not yet covered

- Delivery of game components to a managed arena process: the node agent
  does not stage `games/` yet, and the runtime still refuses templates that
  pin `manifest.game`.
- Synchronous decisions for cancellable actions (GM-005), engine events from
  items and rigs, and scoreboard rendering.
- Applying loadouts to engine inventories, and a `ProgressSink` backed by the
  server's store (the arena driver does not set one yet).
- Live state migration between builds (GM-009).
