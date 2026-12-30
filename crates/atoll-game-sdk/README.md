# Game SDK

Permissive (`MIT OR Apache-2.0`) guest SDK for Atoll games. The crate holds
the WIT contract `atoll:game@0.1.0` in [wit/game.wit](wit/game.wit), its
generated Rust bindings, the `Game` trait with the `export_game!` macro and a
standard library. It depends only on `wit-bindgen` and never on Pumpkin or any
other workspace crate. `tests/license.rs` walks the resolved dependency graph
for `wasm32-wasip2` and fails on a path dependency or any license that is not
permissive; CI also runs `cargo deny` with `deny-permissive.toml`.

## A game is a type

```rust,ignore
use atoll_game_sdk::{Ctx, Game, PlayerId};

struct Hello;

impl Game for Hello {
    fn new(_ctx: &Ctx) -> Result<Self, String> {
        Ok(Self)
    }

    fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
        let _ = ctx.send(player, "Welcome");
    }
}

atoll_game_sdk::export_game!(Hello);
```

`Game::new` runs on `match-created`; the other methods (`round_started`,
`player_joined`, `player_left`, `tick`, `timer`, `signal`, `round_ended`)
have empty defaults. `Ctx` carries the match inputs and typed settings
(`setting_or`), the tick, round and roster, seeded randomness per round, and
the host calls for messages, teleports, timers and finishing a round. Build a
game as a `cdylib` for `wasm32-wasip2` and request every capability it calls
in its manifest; the host answers `HostError::Denied` otherwise.

### Service credentials

Request the `secrets` capability and list names in the game manifest's
`secrets` array. Use `ctx.secret("signing")` or the raw SDK's
`atoll_game_sdk::secret("signing")`. On success, `Secret::expose()` borrows
the value. Debug output hides it. Keep the value out of settings, errors,
logs and player-facing messages. If the deployment omits the name or a
local test has no credential, the call returns `HostError::Denied`.
See [deployment grants](../../docs/guide/game-rules.md#give-a-game-a-service-secret).

## Standard library

| Module | What it offers | Capability |
| --- | --- | --- |
| `teams` | manual joins with capacity, seeded balancing that keeps parties together and reports overflow, friendly fire, standing teams | none |
| `kits` | kits parsed from a setting (`id=item*count@slot`), saved layouts by permanent entry ID with collision repair, equip | `kits` |
| `objectives` | per-player scores mirrored to the host, targets, rankings with shared ranks, team totals, leaders or ties | `scores` |
| `cooldowns` | per-player cooldowns by key, pausable countdowns, both in match ticks | none |
| `progress` | statistic changes and the round `Outcome` (winner or draw, placements, summary) | `stats`, `results` |
| `zones` | box regions parsed from settings, `contains` for player positions (`Ctx::position`) | `positions` |

Progress never leaves the guest directly. The host validates statistics and
the result against the roster, accepts one result per round, and seals the
result with the round's statistic changes into one record when the round
ends. Kits, teams and objectives read their definitions from settings, so the
CMS can change them without a new build.

## Examples

- `examples/capture.rs`: reference minigame. Balanced teams with kits are
  moved to their bases; players on the hill score for their team at most once
  per interval; the first team to the target wins. The zone, bases, kits,
  target, timings and texts all come from settings, so the CMS defines the
  map, kits and texts. A departing scorer keeps their statistics and drops
  out of the rankings and team score. Update any existing copy of the
  template and rebuild the component to get this behaviour. A missing
  winner in an older result cannot be recovered from empty placements.
  [The server test](../atoll-server/tests/all/games.rs) plays it in an
  arena with bots and checks the real inventories;
  `crates/atoll-server/tests/managed_games.rs` plays a full round on a
  managed arena launched by the node agent and reads the durable result back
  from control.
- `examples/ring.rs`: team elimination, best of three. After a countdown a
  player who leaves the ring zone or drops below the floor is out; the last
  team standing wins the round, the first team to a majority of rounds wins
  the match, which is the committed result. Ring, floor, bases, spectator
  spot, kits, round count, timings and texts come from settings.
- `examples/parkour.rs`: the lobby parkour course, played as a game in an
  arena match with per-player runs. Leaving the start zone starts a run timed
  in match ticks; checkpoint zones count in order; dropping below the fall
  height returns the player to the last checkpoint; the finish ends the run.
  At most 21 players run at once; more wait for a free place. The round result
  ranks players by their best time. A player who returns under the same name
  in the same round keeps completed runs and starts any interrupted run over.
  Each new best is recorded when the run
  finishes, as the statistic `best_ticks`, which `game.results.best` reads across rounds and
  restarts. Both games are played by bots on a managed arena in
  `crates/atoll-server/tests/managed_games.rs` (scenarios `ring` and
  `parkour`).
- `examples/skirmish.rs`: two balanced teams with kits, a warm-up timer, hits
  under a cooldown, a team target or a time limit, statistics and a committed
  result. `crates/atoll-game-host/tests/stdlib.rs` plays it through the host.
  If a round ends during warm-up, its pending timer can start the next
  fight early in the same match.
- `examples/test_game.rs` and `examples/test_game_next.rs`: the host's raw
  fixtures (`RawGame`, `export_raw_game!`). They share
  `examples/fixture/game.rs` and differ only in their build marker, so hot
  reload tests can tell the builds apart.
