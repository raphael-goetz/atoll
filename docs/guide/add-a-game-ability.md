# Give games a new ability

You'll make the runner's stick in Chase report how much light a block emits.

**You need** an [Atoll checkout](first-change.md), [Rust with `wasm32-wasip2`](../../rust-toolchain.toml)
and the [server build inputs](../../crates/atoll-server/README.md#build-inputs-and-offline-test).
Work from the repository root. `ctx.emitted_light` is an example you'll add locally.

## How a game talks to the server

The host runs one WebAssembly program, or component, per match. A Java plugin
might call the engine directly. Here the game, called the guest, can only use
the interface the host offers. It has no direct access to files or the network.

| Where | What happens when a game reads a block |
| --- | --- |
| [`atoll-game-sdk/wit/game.wit`](../../crates/atoll-game-sdk/wit/game.wit) | The interface file (WIT) gives each call a name, inputs and a return type. |
| [`atoll-game-sdk/src`](../../crates/atoll-game-sdk/src/lib.rs) | The Rust library for games (SDK) turns `ctx.block(pos)` into an interface call. |
| [`atoll-game-host`](../../crates/atoll-game-host/src/state/play.rs) | The host checks permission, limits and coordinates. |
| [`atoll-server`](../../crates/atoll-server/src/games.rs) | The server supplies a read-only view of this match's world. |
| [`atoll-pumpkin`](../../crates/atoll-pumpkin/src/tick/matches.rs) | Only this crate reaches into the engine to read the loaded block. |

## Is it there already?

Search `game.wit` and the [SDK modules](../../crates/atoll-game-sdk/README.md#standard-library).
A [capability](game-rules.md#what-the-game-can-ask-for) is permission to use a group of calls.

| I want to… | Start in the SDK | Look for |
| --- | --- | --- |
| Send a message or move a player | [`game.rs`](../../crates/atoll-game-sdk/src/game.rs) | `messages`, `teleport` |
| React to a hit or an item click | `Game::input` in `game.rs` | `events`, `InputEvent` |
| Read terrain or show a title | [`play.rs`](../../crates/atoll-game-sdk/src/play.rs) | `world-view`, `screen` |
| Change a block | [`lib.rs`](../../crates/atoll-game-sdk/src/lib.rs) | `blocks::set_block` |
| Pick teams or score points | [`teams`](../../crates/atoll-game-sdk/src/teams.rs), [`objectives`](../../crates/atoll-game-sdk/src/objectives.rs) | Teams need no permission. Scores need `scores`. |

**It worked if you found `block` in `interface world-view`.** It returns a state ID.
Follow its path to read the light that state emits. Sunlight and nearby lights don't count.

## Add a read without breaking old games

1. In [game.wit](../../crates/atoll-game-sdk/wit/game.wit), add two lines after `block`.

   ```wit
   block: func(pos: block-pos) -> result<u32, host-error>;
   /// Light emitted by this block (0 to 15), or none without a sample.
   emitted-light: func(pos: block-pos) -> result<option<u8>, host-error>;
   ```

   The SDK and host generate `emitted_light` from WIT. Skip this edit and the method
   is missing from the trait (E0407). Skip step 2 and its implementation is missing (E0046).

   Keep `atoll:game@0.1.0`. The [host](../../crates/atoll-game-host/src/lib.rs) checks imports for `0.1.x`.
   You can add host calls. Never change or remove old calls or types, or require
   new callbacks from old games. The SDK's `interactive-game` includes `game` and
   adds the optional `events` export. Leave the [legacy WIT](../../crates/atoll-game-sdk/examples/legacy/game.wit) frozen.
   Update the host before loading games that use the new call.

2. In [the host's play.rs](../../crates/atoll-game-host/src/state/play.rs), add this
   beside `block` in `impl world_view::Host for MatchState`. `Checked` returns a value or `HostError`.

   ```rust
   fn emitted_light(&mut self, pos: BlockPos) -> Checked<Option<u8>> {
       self.group(Capability::WorldView)?;
       let pos = block_pos(pos)?;
       let view = self.data.play.view.as_ref();
       Ok(view.and_then(|view| view.emitted_light(pos)))
   }
   ```

   The [host policy](../../crates/atoll-game-host/src/policy.rs) rejects builds that request or import forbidden groups.
   Every game with `world-view` gets this read. Without that permission, `group`
   returns `Denied` before `block_pos` can return `InvalidArgument`. For players,
   check `self.member(player)?` like `motion`. The number the host gives a player
   on join, called a handle, expires when they leave.

   `group` charges one call and one `world-view` unit. One unit covers one loaded
   block. The group allows 64 per callback (one call into the game) and 128 per
   match tick. The default across groups is 256 calls per callback. Bound larger
   jobs and charge up front. `free_way` caps distance at 32 blocks and charges
   seven more units. The host also [limits memory and WebAssembly instructions](../architecture/game-host.md#budgets).

3. Rust still can't find `emitted_light` on `WorldView` (E0599). In [atoll-types/src/play.rs](../../crates/atoll-types/src/play.rs),
   add it beside `block` in that trait. The [virtual world](../../crates/atoll/src/games/simulation/interaction.rs) uses this default.

   ```rust
   /// Light emitted by a loaded block, if available.
   fn emitted_light(&self, _pos: [i32; 3]) -> Option<u8> {
       None
   }
   ```

4. Follow `view: ctx.game_world(id)` in [MatchGames::step](../../crates/atoll-server/src/games.rs)
   to `game.set_world(Arc::clone(view))` in `MatchGames::run`. Keep both lines.
   Without a view you get `None`. [World changes](../architecture/game-host.md#effects-and-the-tick) wait for the next tick boundary.

5. In [tick/matches.rs](../../crates/atoll-pumpkin/src/tick/matches.rs), override the default
   beside `block` in `impl WorldView for Loaded`. Reuse `block` so the read never loads a chunk.

   ```rust
   fn emitted_light(&self, pos: [i32; 3]) -> Option<u8> {
       if !self.current() {
           return None;
       }
       let (id, _) = self.block(pos)?;
       Some(BlockStateId::new(id)?.to_state().luminance)
   }
   ```

   Keep engine types here. If you need a change inside `vendor/pumpkin`,
   [discuss it first](../adr/0002-pumpkin-integration.md). Give each agreed patch its own commit.
   Log its ID, date, files, purpose and upstream status in [vendor/PATCHES.md](../../vendor/PATCHES.md).

**It worked if you can trace the read to `luminance`.** Stone gives `Some(0)`.
An unloaded block gives `None`. Skipping the override makes even glowstone return `None`.

## Let Rust games use the call

1. In [the SDK's play.rs](../../crates/atoll-game-sdk/src/play.rs), add this beside `Ctx::block`.
   `call!` picks the first expression for WebAssembly and the second for native tests.

   ```rust
   /// Read a block's own light level (`world-view`).
   pub fn emitted_light(&self, pos: BlockPos) -> Result<Option<u8>, HostError> {
       call!(
           host::world_view::emitted_light(pos),
           Ok(self.mock.light.get(&[pos.x, pos.y, pos.z]).copied())
       )
   }
   ```

2. In `Mock`, the stand-in for the host, add `light` after `blocks`. A missing field
   gives E0609 on a native build. The mock supplies answers without checking permissions.

   ```rust
   pub blocks: BTreeMap<[i32; 3], u32>,
   /// Light emitted at each sampled position.
   pub light: BTreeMap<[i32; 3], u8>,
   ```

   Add this test beside `trial` in the same file's `mod tests`.

   ```rust
   #[test]
   fn emitted_light_distinguishes_zero_from_unknown() {
       let mut ctx = Ctx::new(MatchInfo {
           match_id: 1,
           seed: 1,
           game: "trial".into(),
           version: "1".into(),
           settings: vec![],
       });
       let pos = BlockPos { x: 1, y: -61, z: 0 };
       assert_eq!(ctx.emitted_light(pos), Ok(None));
       ctx.mock.light.insert([1, -61, 0], 0);
       assert_eq!(ctx.emitted_light(pos), Ok(Some(0)));
   }
   ```

3. In [Chase](../../crates/atoll-game-sdk/examples/play.rs), find `InputEvent::ItemUsed` in `Game::input`.
   Inside the runner's stick check, insert the reading before `remove_prop`.

   ```rust
   let lamp = atoll_game_sdk::BlockPos { x: 1, y: -61, z: 0 };
   match ctx.emitted_light(lamp) {
       Ok(Some(n)) => check(ctx, ctx.send(used.player, &format!("Lamp {n}"))),
       Ok(None) => check(ctx, ctx.send(used.player, "Lamp unknown")),
       Err(error) => ctx.log(error_name(error)),
   }
   check(ctx, ctx.remove_prop(0));
   ```

   Chase's tests grant `events`, `world-view` and `messages`. In your own game,
   include these in `game.json` under `capabilities`. If Rust can't find the method
   on `Ctx`, check step 1 and [your project's SDK copy](game-rules.md#if-a-cue-never-appears).

4. Add this to the `world-view` row in [the game author guide](game-rules.md#what-the-game-can-ask-for).

   > `emitted_light(pos)` reads a block's own light level from 0 to 15. It returns `None` for unloaded terrain or in the virtual test.

   ```sh
   cargo test --locked -p atoll-game-sdk --lib emitted_light
   cargo build --locked -p atoll-game-sdk --target wasm32-wasip2 --example play
   ```

**It worked if the native test distinguishes zero from `None` and Cargo builds `play.wasm`.**

## Check the host and a bot in the world

1. In [the host's play.rs](../../crates/atoll-game-host/src/state/play.rs), add this to `impl WorldView for Hall` in `mod tests`.

   ```rust
   fn emitted_light(&self, pos: [i32; 3]) -> Option<u8> {
       (pos == [1, -61, 0]).then_some(15)
   }
   ```

   After that `impl`, check permission, coordinates and the 65th read in one callback.

   ```rust
   #[test]
   fn emitted_light_checks_the_grant_position_and_cost() {
       let mut game = state(1);
       let read = world_view::Host::emitted_light;
       let pos = BlockPos { x: 1, y: -61, z: 0 };
       assert!(matches!(read(&mut game, pos), Err(Denied)));
       game.granted.insert(Capability::WorldView);
       assert!(matches!(read(&mut game, pos), Ok(None)));
       game.data.play.view = Some(Arc::new(Hall));
       let bad = BlockPos { y: 320, ..pos };
       assert!(matches!(read(&mut game, bad), Err(InvalidArgument)));
       game.begin_callback();
       for _ in 0..64 {
           assert!(matches!(read(&mut game, pos), Ok(Some(15))));
       }
       assert!(matches!(read(&mut game, pos), Err(LimitExceeded)));
   }
   ```

2. In [tests/host.rs](../../crates/atoll-game-host/tests/host.rs), find `interactions_are_scoped_to_roster_grant_round_and_build`.
   Add the message check after the stick click. This test runs the component without a world.

   ```rust
   assert!(game.input(click.clone()));
   let effects = game.take_effects();
   assert!(effects.contains(&Effect::Message {
       player: runner,
       text: "Lamp unknown".into(),
   }));
   ```

   ```sh
   cargo test --locked -p atoll-game-host --lib --test host -- emitted_light interactions_are_scoped original_contract
   ```

   Look for three passes. In `original_contract_runs_without_the_optional_input_export`,
   [legacy](../../crates/atoll-game-sdk/examples/legacy.rs), built from the frozen WIT, must welcome a player and end a round.

3. In [the server test](../../crates/atoll-server/tests/all/games.rs), find `chase_delivers_private_outlines_and_a_lethal_tag_without_respawn`.
   After the stone floor loop, replace the middle block before attaching Chase.

   ```rust
   let lamp = atoll_pumpkin::game_block_state("minecraft:glowstone").ok_or("no glowstone")?;
   server.set_match_block(id, [1, -61, 0], lamp).await?;
   games.attach(id, 1, "chase")?;
   ```

   Add a wait before the cooldown check. The last command starts a local arena.

   ```rust
   runner.wait_for(system("item used"), WAIT).await?;
   runner.wait_for(system("Lamp 15"), WAIT).await?;
   ```

   ```sh
   cargo check --locked -p atoll-server --test all
   cargo test --locked -p atoll-server --test all chase_delivers_private_outlines_and_a_lethal_tag_without_respawn
   ```

**It worked if the runner receives `Lamp 15` in the local arena and the test passes.**
If the new wait times out, check the coordinates, the server's view and the `Loaded` override.
