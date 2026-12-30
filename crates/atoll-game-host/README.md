# Game host

Runs Atoll games as WebAssembly components with Wasmtime. One `GameHost` per
server process validates, compiles and activates builds; each `GameMatch` is
one store and one instance for one match. See
[the architecture note](../../docs/architecture/game-host.md).

```rust,ignore
let host = GameHost::new(HostPolicy::default())?;
let manifest = GameManifest::new("duel", "1").with_capability(Capability::Messages);
host.activate(manifest, &component_bytes)?;
let mut game = host.create_match(match_id, seed, "duel")?;
game.player_joined(uuid, "Alpha");
game.start_round();
game.tick();
for effect in game.take_effects() {
    // Apply through the engine adapter at the next tick boundary.
}
```

- The host rejects a build that requests or imports a
  [capability](src/manifest.rs) the policy forbids. If the policy allows it
  but the manifest omits it, the call returns `denied` and the host records
  the refusal.
- A call such as `messages.send` returns `limit-exceeded` if it would exceed
  the call or effect [budget](../../docs/architecture/game-host.md#budgets).
  The match can continue. A trap or exhausted fuel ends that match with an
  `EndReason`.
- Progress: loadouts, statistics and results are validated match state. Each
  round end seals one `RoundRecord` for the `ProgressSink` given to
  `GameHost::with_progress`; refused records wait in the match outbox.
- Hot reload: `activate` a new build. New matches use it at once; running
  matches switch at their next round end only if the new manifest allows
  `between-rounds`.

## Tests

`cargo test -p atoll-game-host` builds the fixture guests from
`crates/atoll-game-sdk/examples` for `wasm32-wasip2` (`rustup target add
wasm32-wasip2`) into `game-guests` under Cargo's target temporary directory.
That is a separate target directory, so the nested build never waits on the
outer build's lock. Other crates use the same builder through the `testing`
feature. `tests/stdlib.rs` plays the SDK's `skirmish` example. Compiled components are never checked in.
