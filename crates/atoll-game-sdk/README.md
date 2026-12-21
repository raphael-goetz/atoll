# Game SDK

Permissive (`MIT OR Apache-2.0`) guest bindings for Atoll games. The crate
holds the WIT contract `atoll:game@0.1.0` in [wit/game.wit](wit/game.wit) and
its generated Rust bindings. It depends only on `wit-bindgen` and never on
Pumpkin or any GPL crate; check with
`cargo tree -p atoll-game-sdk --target wasm32-wasip2 -e normal`.

Step 91 ships the minimum a game needs: implement `atoll_game_sdk::Game`,
call the capability modules (`messages`, `teleport`, `blocks`, `timers`,
`scores`, `host`) and export it with `atoll_game_sdk::export_game!(MyGame)`.
Build a game as a `cdylib` for `wasm32-wasip2`. Request every capability the
game calls in its manifest; the host answers `HostError::Denied` otherwise.
Macros and the standard library follow in step 92.

`examples/test_game.rs` and `examples/test_game_next.rs` are the host's test
fixtures. They share `examples/fixture/game.rs` and differ only in their build
marker, so hot reload tests can tell the builds apart.
