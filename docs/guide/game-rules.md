# Write your own rules in Rust

You'll build a game on your computer, test it with bots and upload the
code to a development game. Each match runs its own copy of your compiled
Rust code, called a WebAssembly component.

**You need** Rust with the `wasm32-wasip2` target and the Atoll program.
To upload, [make a Capture game](make-a-game.md) with the key
`hill` and [sign in](terminal.md#sign-in-and-run-an-operation).

> **Careful.** Only build projects you trust. A Rust build can run code with
> your permissions. Cargo compiles on your computer. Atoll doesn't compile
> the project on the server.

## Build your first project

The generated tests start Atoll themselves. They use `ATOLL` if you set it.
Otherwise they look for `atoll` on your command search path (`PATH`). If
typing `atoll` works from any folder, skip to step 1.

If you run from source or use a full path, set `ATOLL` first. Choose one line.
`$PWD` stands for the folder you're in when you run it.

| Where you start | What to type |
| --- | --- |
| In the `atoll` source folder after the [quickstart](quickstart.md#start-from-source) | `export ATOLL="$PWD/target/debug/atoll"` |
| In the unpacked archive | `export ATOLL="$PWD/atoll"` |
| Anywhere else | `export ATOLL="/full/path/to/atoll"` with your own path |

Stay in that terminal and go to the folder where you keep your games.
Replace the first `atoll` in each command below with `"$ATOLL"`, as in
`"$ATOLL" game new hill --template capture`. In a new terminal, set
`ATOLL` again.

1. Start a project in a new folder.

   ```sh
   atoll game new hill --template capture
   cd hill
   ```

   Atoll prepares the files in a temporary folder beside the destination.
   The filesystem must support moving that folder without replacing an
   existing one. An interruption can leave the temporary folder behind.

2. Edit the template in `src/lib.rs`. The game library and its interface
   files are in `sdk/`. The starter, SDK and WIT bindings are available
   under MIT or Apache-2.0. See `sdk/LICENSE-MIT` and `sdk/LICENSE-APACHE`.
3. Check the local settings and bot tests in `game.json`.
4. Build the component. The first build downloads `wit-bindgen`. The command
   prints a digest, a fingerprint of the finished file.

   ```sh
   atoll game build .
   ```

   If you use a Cargo wrapper, keep Cargo's JSON artifact messages on
   standard output. After a failed build, build again before checking or
   pushing. Those commands can still find an older component on disk.

5. Run the tests on your machine with the limits of `game.test`. A broken
   objective or a timer that outlives its round fails the test.

   ```sh
   atoll game check .
   ```

   To build and check in one step, run `cargo test` inside `hill`. If it
   says `install atoll, or name its executable in ATOLL`, check that
   `ATOLL` points to the program itself, using its full path.
6. Check the requested permissions and secret names first. A normal staff
   push applies the change without pausing for review. Replace `<id>` with
   your network ID from `atoll ops call network.directory`.

   ```sh
   atoll game push . --key hill --scope '{"network":"<id>"}'
   ```

7. Run **Test with bots** on the game in Studio before you publish.

**It worked if the network report shows `"suite": "author"` and the checks
pass.** Your tests replace the template's tests. They prove only what
you asked the bots to do. Network tests use the game's saved entries.
The settings in `game.json` are for local tests.

If the push fails, check that the game already exists and the component
is at most 8 MiB. The host checks its digest, size and interface and starts
it once to plan and again to apply. The plan and local check list imported
interfaces missing from your grants, the permissions the game asks for.

## Give players something to do

1. Pick a player action to react to, such as using an item.
2. Add the permissions for the action and its effects to `game.json`.
3. Handle the event in `Game::input`. Try the [stick example](#step-forward-with-a-stick)
   or [float a lantern](#float-a-lantern-down-a-corridor).
4. [Test the interaction](#test-interactions) before pushing the build.

### What the game can ask for

The [chase example](../../crates/atoll-game-sdk/examples/play.rs) uses all
twelve groups below. The runner gets a stick and a private floating lantern.
Using the stick gives the runner a burst of speed and lets the pursuer see
their outline. The pursuer wins by hitting the runner before time runs out.
Late arrivals watch.

Add the groups you use to `capabilities` in `game.json`. Keep the older grants
you still need, such as `positions` for `ctx.position` and `kits` for `ctx.equip`.
Use the player handles from this match. A handle expires when its player
leaves. For a cue, `Some(player)` means one viewer and `None` means everyone
in the match. There are 20 ticks in a second.

| Grant | Calls on `ctx` |
| --- | --- |
| `sounds` | `sound` plays a vanilla event or a sound of the release. `Sound::new(name)` follows the listener. Add `.at(point)` for a fixed origin. Set `channel`, `volume` (0–4) and `pitch` (0.5–2). `stop_sound` filters by name and channel. Use `None` for either open filter. |
| `screen` | `title` takes a `TitleCard` with text, subtitle and fade-in, stay and fade-out times. `action_bar` writes above the hotbar. `boss_bar` takes a slot from 0 to 3 and a `Bar` with text, colour and progress from 0 to 1. Pass `None` to remove a title or bar. |
| `particles` | `particles` shows `Dust::point(at, 12, 0x00ffff)`. Set `spread` from 0 to 8. Add `.line_to(end)` to distribute the 1–32 particles over a line up to 128 blocks long. |
| `condition` | `effect` sets a status such as `Status::Darkness`, `Blindness`, `Slowness`, `Speed`, `Invisibility` or `Strength`. Use level 1–10 and up to 72,000 ticks, or zero ticks to remove it. `health` and `set_health` use `Vitality { current, maximum }` in half hearts. `heal` stops at the maximum. `push` sets velocity in blocks per tick. `hold(player, true)` stops movement and `false` releases it. |
| `visibility` | `hide(player, Some(viewer), true)` hides a player from one other player. Use `None` to hide from everyone. `glow(player, viewer, true)` shows an outline to one other player. Pass `false` to undo either change. |
| `combat` | `side` sets a side from 0 to 15. Everyone starts on side 0. `allow_damage(1, 2, false)` stops side 1 hurting side 2. Set the reverse direction separately. |
| `events` | Implement `Game::input` for `InputEvent::ItemUsed` (player, item and slot), `BlockUsed` (player and block position), `Hit` (victim, optional attacker and damage) and `Down` (victim and optional attacker). |
| `watching` | `watch(player, true)` makes someone an unseen spectator who cannot interact or score. Pass `false` to return to play. `revive(player, at)` returns a player at full health at a point you choose. |
| `world-view` | `block` reads a loaded block at a `BlockPos`. `block_state("minecraft:candle[candles=3,lit=true]")` resolves a state ID. `look` gives a player's direction. `free_way` finds a clear destination up to 32 blocks away. `line_clear` tests a ray. `motion` and `arrow_crossed` read the current tick. |
| `items` | `lock_slot(player, 0, true)` prevents moving or dropping the first hotbar slot. Use `false` to unlock. `item_cooldown(player, "minecraft:stick", 120)` shows a six-second cooldown. Zero ticks clears it. |
| `props` | `show_prop` places an item display in one of 32 slots. `glide_prop` moves it and `remove_prop` clears the slot. |
| `rules` | `restrict` sets all five switches together in `Restrictions` with `no_hunger`, `no_healing` (natural healing), `no_drops`, `no_breaking` and `no_placing`. The arena already stops the clock and weather cycle. `sky(18000, Weather::Thunder)` sets a storm at midnight. `lightning(at)` shows a flash without damage or fire, at most once every 20 ticks per match. |

### Damage and respawning

Set damage rules before combat. The engine applies them immediately and
reports what happened on a later callback. To handle a lethal hit without a
death screen, grant `combat`, `events` and `watching`, then call
`ctx.intercept(true)` when the round starts. On `Down`, choose `watch` or
`revive`. The server closes the player's inventory and holds them still.
After 100 ticks without an answer, the host lets them watch and writes a
line in the game log. A player eliminated this way returns to world spawn
at full health when released. A voluntary watcher keeps their health and
returns to the place they left.
Use `revive` to choose another destination. It clears falls, fire and frost.

A real death also reports `Down`. Arenas disable the respawn screen and
automatically respawn anyone still dead at cleanup. While health is zero
the host refuses `set_health`, `heal`, `watch` and `revive` with
`InvalidArgument`. A kit and a start teleport wait for a player who is
respawning. The server waits for room to deliver both, then equips the
latest kit before the move. Both expire when their round ends. Locked slots
survive a normal respawn while the lock is active. The server restores the
selected hotbar slot when it hands control back.

### Visibility and movement

`hide` leaves the player's name in the tab list. A viewer who cannot see
the player cannot hear their footsteps or hurt sounds, land a hit on them
or catch them with a fishing hook. Projectiles pass through them. A watcher
also disappears from the tab list and cannot interact. A player on hold
can still turn to look around.

With `world-view`, `ctx.motion(player)?` returns the sneak and sprint flags
and a wrapping count of main-hand swings. Compare consecutive counts to
notice a swing at empty air. A simulation may return `None`.
`ctx.line_clear(start, end)?` checks up to 32 blocks, including the endpoints.
Equal points test a single block. Partial collision shapes and unloaded
blocks obstruct the ray. `ctx.arrow_crossed(centre, radius)?` checks the paths
of up to 128 moving arrows against a sphere of radius 0–2 blocks.

### Inputs and results

A main-hand block click can report both `BlockUsed` and `ItemUsed`.
The client's off-hand retry does not repeat the block event. Each player
can have up to eight ordinary inputs queued. When a batch fills, a lethal
hit and its `Down` can go first. The server discards older queued clicks
and hits involving the victim. The host defers a confirmed pair together
when fuel runs low. An input from an old connection does not follow a
returning player. When several players leave together, the host retires
all their handles before the first `player-left`. If an unsealed result
names a departing winner, the host withdraws it. The game can submit a
new one while the round is still active.

Use `Outcome::team("blue")` for a team win. A player called Blue can
leave on the winning tick without cancelling that result. Use
`Outcome::winner(name)` when the winning label should identify a player.
Both calls use the `results` grant and share the one-result limit.

### Items and pictures

Item and outline feedback targets Java clients. A kit takes a vanilla name
like `minecraft:stick` or the item's permanent `cnt_…` ID. Slots 0–35 are
inventory, 36–39 run from boots to head, and 40 is the offhand. Use that
same item name or ID for cooldowns and to match `ItemUsed`. While a kit slot
is locked the server also blocks bulk transfers, pick item, recipe autofill
and transfers to item frames or armour stands that could move its contents.
The building restrictions cover frames, paintings and armour stands.
`no_placing` also stops boats and rafts.
For an explicit content ID, deploy checks the tested item against the active
dev release and its published Java pack. For optional equipment, use
`ctx.released_item(key)` with the `kits` grant and keep a vanilla fallback.

With the `screen` grant, `ctx.picture(Some(player), hud_key, "Caught", 16)`
shows a title HUD for 16 ticks. Use `None` for everyone. A player without
the pack or with `/pictures off` sees the text above the hotbar. See the
[example bundle](../../crates/atoll-game-sdk/examples/ghost-house/look/README.md)
for the asset list and title binding.

### Step forward with a stick

To let the holder of a stick step forward, grant `positions`,
`world-view`, `teleport`, `items`, `sounds` and `events`. Call this helper
from `Game::input` on `ItemUsed` and handle its error. The path check tests
room for the player's body, treats unloaded terrain as blocked and stops even
at partial blocks with collision. Check the floor separately if a fall matters.

```rust
use atoll_game_sdk::{Ctx, HostError, ItemUse, Sound};

fn step(ctx: &Ctx, used: ItemUse) -> Result<(), HostError> {
    if used.slot == 0 && used.item == "minecraft:stick" {
        let player = used.player;
        let from = ctx.position(player)?;
        let to = ctx.free_way(from, ctx.look(player)?, 4.0)?;
        ctx.teleport(player, to)?;
        ctx.item_cooldown(player, &used.item, 120)?;
        ctx.sound(Some(player), Sound::new("minecraft:block.note_block.pling"))?;
    }
    Ok(())
}
```

### If a cue never appears

The host can refuse a call with `Denied`, `InvalidHandle`, `InvalidArgument`
or `LimitExceeded`. Earlier accepted calls still count. A successful call
queues a change. A scene has priority over the game's title while it owns
the screen. A title skipped then is never replayed. For a result sequence
that players must see, allow time before `finish_round`. A queued match
can close as soon as the result is stored. Controls, props and world rules
reset immediately at round end. Action bars last 60 ticks from the last
update. Titles have up to 100 more ticks to finish. Remaining boss bars
and sounds also end after 100 ticks. Updating a bar or replaying a sound
gives it to the new round. Departure, match end, a build swap or a trap
clears outstanding cues immediately. See the
[game host](../architecture/game-host.md) for budgets.

Existing components run unchanged. The extra event export is optional.
To use it in an older project, create a fresh project alongside yours with
`atoll game new`, review any local edits and update the whole `sdk/` directory
including `sdk/wit/game.wit`. The SDK's `export_game!` supplies the export.

### Float a lantern down a corridor

Grant `props`. Slot 0 below belongs to this match. The lantern stays bright
in the dark and glides eight blocks in two seconds. Call
`ctx.remove_prop(0)?` later to take it away.

```rust
use atoll_game_sdk::{Ctx, HostError, Prop, Vec3};

fn light_the_way(ctx: &Ctx) -> Result<(), HostError> {
    let start = Vec3 { x: 2.5, y: 66.0, z: 1.5 };
    let mut lamp = Prop::new("minecraft:lantern", start);
    lamp.full_bright = true;
    ctx.show_prop(0, None, lamp)?;
    ctx.glide_prop(0, Vec3 { z: 9.5, ..start }, 0.0, 0.0, 40)
}
```

Showing another item in the same slot (0–31) replaces it for all its
viewers. `Some(player)` is private to that connection. Late arrivals and
returning players see public props at their latest destination. The body
has no collision, click action or saved entity. Use a vanilla item key
or an item content ID from the release. A client waiting for the pack
sees the same placeholder as in its inventory. If the new item is missing
from the release, the old display stays. A busy match can delay the
initial display for a late arrival.

Set `scale` from 0.1 to 8, `yaw` from −360 to 360 degrees and `pitch` from
−90 to 90. The default `PropTransform::Fixed` uses the item frame model.
Choose `PropTransform::Head` for the worn model. Each glide samples the
light at its destination unless `full_bright` is set. A glide takes 0–59 ticks.
Zero moves at once. Gliding an empty slot returns `InvalidHandle`. Removing
an empty slot succeeds.

## Test interactions

1. Run `atoll game new chase --template parkour` in a fresh directory.
2. Open the `chase` folder.
3. Replace `src/lib.rs` with the [chase example](../../crates/atoll-game-sdk/examples/play.rs).
4. Replace `game.json` with this test.

```json
{
  "template": "parkour",
  "capabilities": [
    "messages", "positions", "kits", "results", "sounds", "screen", "particles",
    "condition", "visibility", "combat", "events", "watching", "world-view",
    "items", "props", "rules"
  ],
  "settings": {"round_ticks": "160", "spawn": "0.5 64 0.5"},
  "scenario": {
    "players": 2,
    "steps": [
      {"act": {"do": "walk", "to": {"setting": "spawn"}}},
      {"told": "Run!", "act": {"do": "see_prop", "slot": 0, "item": "minecraft:lantern"}},
      {"told": "Run!", "act": {"do": "use_item", "slot": 0}},
      {"told": "Run!", "act": {"do": "hear", "text": "item used"}},
      {"act": {"do": "see_prop", "slot": 0}},
      {"told": "Run!", "act": {"do": "use_block", "at": {"setting": "spawn", "offset": [1, -1, 0]}}},
      {"told": "Run!", "act": {"do": "hear", "text": "block used"}},
      {"act": {"do": "hit", "target": 1}},
      {"told": "Run!", "act": {"do": "hear", "text": "hit"}}
    ],
    "expect": {"end": "winner", "name": "pursuer"},
    "failure": []
  }
}
```

5. Run `atoll game build .` inside `chase`.
6. Run `atoll game check .`.

**It worked if the pursuer wins and the replays agree.** The empty failure
path in this example should have no winner.

### Write a bot script

Use 1–8 bots and up to 256 steps per path. By default all bots act.
`told` selects bots that have already received matching text. `hear`
waits for a match after the last one heard. Both check messages, screen
text and sound names. Use `{"act":{"do":"wait","ticks":20}}` for a pause.
`use_item` selects hotbar slot 0–8 or uses the off hand (40). `use_block`
clicks the block containing a point with both hands, after adding the
optional offset. `hit` numbers bots from 1 in join order and excludes
the target from the attackers. `see_prop` waits for the selected bots to
see an item in a slot. Omit `item` to wait for an empty slot. Add
`"at": {"setting": "goal"}` to compare the destination of a glide, even
while the client is still animating it.

The suite replays both paths with virtual ticks. The failure path must end
without a winner unless you named an opponent. Then that opponent must win. Virtual bots walk through empty space. Block queries see
air and up to 65,536 blocks written by the game. A push moves the bot once
and each permitted hit deals one point. The objective also runs with real
bots on the map, where reach, weapons, terrain and physics matter. Check
the timeline for the recipients of messages, sounds, screen text and props.
It also shows guest log lines, denied grants and effects the host could
not deliver. On a running arena, an operator can use `game log <match>`
in the server console to print up to 256 lines. The server keeps the
final logs of the last 16 detached games until they are displaced or
the server stops.

### Test a response without a server

For a fast Rust unit test on your machine, use
`atoll_game_sdk::play::MockGame::<MyGame>::create(info)` with a `MatchInfo`.
Call `player_joined` and `round_started`, set query answers such as
`game.mock().positions` and deliver an event with `game.on_input(event)`.
Assert the ordered `play::Action` values from `game.mock().take()`. Set
`game.mock().refuse_next.set(Some(HostError::Denied))` to test a refusal.
The [mock](../../crates/atoll-game-sdk/src/play.rs) records requests.
Run the suite to check grants, budgets and server behaviour.

## Try a build without restarting the server

You can reload a running `dev` server if the world and server runtime stay the same.

1. Upload the new build with `atoll game push`.
2. Look up the group in `game.get`.
3. Find its current instance ID and generation in `instance.list`.
4. Replace the placeholders and generation in **both** commands below.
5. Run the first command to queue the change.
6. Repeat the second command until its `sequence` matches the first.

```sh
atoll ops call game.reload --review --input \
  '{"network_id":"<id>","group_id":"<group>","instance_id":"<instance>","generation":1,"key":"hill"}'
atoll ops call dev.profile.get --input \
  '{"network_id":"<id>","group_id":"<group>","instance_id":"<instance>","generation":1}'
```

**It worked if `accepted` is true and `build` shows the new component.**
On refusal the previous build stays available.

The server keeps the [secrets](#give-a-game-a-service-secret) that it got at
its start. A build that asks for another one is refused with its name: grant
it with `game.deploy`. If the new build asks for a secret that the server
holds, the reload needs `secrets.manage`, like a deployment.

A reload needs `network.write`.
Deploying or reloading by game key also needs `content.read`, `maps.read`,
`maps.release` and permission to release the selected map. Reading the profile
needs `dev.debug`. You can also see the build and acknowledgement in
`instance.list` under `runtime.dev`.

Current matches keep their builds. To try the change with the players in a
specific match, add `"match_id": 1` to the reload input, using the number from
`runtime.arena.matches`. This requires confirmation by staff with
`ops.production`. Review the round and player count in the plan. Queue-owned
matches cannot be restarted this way. If the round ends or changes before
delivery, the server refuses the swap. A successful swap aborts the active round and starts
a new one in the same world with the same players. The guest starts fresh.
Its private state and timers do not carry over. A scene that runs in the match
ends, and its viewers get their camera, HUD and title back.

On a development server, omit `build` from `arena.match.game` to use the
current default, as the queue does. An explicit digest selects those exact
bytes, including when you select the original build after a reload.

To try a previously pinned build, replace `"key":"hill"` with `"revision":1`.
Choose a revision of this server's template with the same map selectors and
roster. Only the game and its manifest may differ. A process restart restores
the deployed revision. Use `game.test` and `game.deploy` for a lasting change.

If the server's group follows a content environment, a new release starts a
new server beside the old one. Current matches finish on the old server with
the game that you tried. The new server starts with the deployed game. A
reload on the old server is refused from then on, so reload the game on the
new server once it is ready.
Older groups created with the `arena` server settings still replace servers in stages.

## Give a game a service secret

> **Careful.** Only grant credentials to a game, server build and node you trust. A game
> that can read a credential can deliberately disclose it through gameplay.
> Use a separate credential for each service and deployment environment.

An older project contains its own copy of the SDK and WIT. Use the current
`atoll game new` to create a fresh project alongside it. Update the old
project's `sdk/` from that copy, including `sdk/wit/game.wit`, before
rebuilding. Check for local edits first.

1. In `game.json`, add `"secrets"` to the existing `capabilities` array
   and add a top-level `"secrets": ["signing"]`. In Rust, read it with
   `ctx.secret("signing")` and borrow the value with `expose()`. Handle
   `HostError::Denied` safely. Local checks, build validation and `game.test`
   run without live credentials. The activation probe on a managed server
   can read granted secrets even if the build fails activation. Disable
   the feature when the credential is absent. Never put a fallback value
   in the game or its settings.
2. Review the names and capabilities in `game.json` before pushing.
   A normal staff `atoll game push` applies the development build without
   displaying its plan. Test the component again after pushing.
3. Use `secret.set` with `secrets.manage`. For the example above, supply
   `environment` as `dev`, `service` as `game-hill`, `name` as `signing`
   and the credential in `value`. Use 8 bytes to 8 KiB with no leading or
   trailing whitespace. Select the network explicitly. For multiline values,
   use the CLI and encode the line breaks in the JSON string. Pipe
   the complete JSON object from a credential manager into each command
   below. Review the first plan before applying it with identical input.
   Keep the value out of command arguments, shell history and project files.

   ```sh
   atoll ops call secret.set --scope '{"network":"<id>"}' --plan --input -
   atoll ops call secret.set --scope '{"network":"<id>"}' --apply "$PLAN_ID" --input -
   ```

4. As a staff member with `secrets.manage` and deployment rights, grant
   the requested names the server needs. Repeat the grant on each deployment.
   Omitting `secrets` grants nothing, including when you use **Try it
   yourself** in Studio. A rollback restores that build's grants.

   ```sh
   atoll ops call game.deploy --review --scope '{"network":"<id>"}' \
     --input '{"key":"hill","secrets":["signing"]}'
   ```

For a hand-written template, set `manifest.secrets` to an array of up to
16 distinct names. Use 1 to 64 lowercase letters, digits, dots, dashes or
underscores per name. The service is the group name. The environment is
the group's deployment environment, independent of the Kraken release.
Publishing the template and binding a revision with grants to a group both
require `secrets.manage`. The template plan shows the names. The game gets
only names it also requested. The standalone proxy keeps its own files.

### Rotate or delete a credential

Run `secret.set` again with the same scope and name and a new value.
Replacing an existing value in a production environment requires a staff
session with `ops.production`. Review the plan and pass its digest with
`--approve-plan "$DIGEST"` on the apply command above. Creating a new
value does not require that confirmation.
`secret.list` requires `secrets.read` and shows versions and
`stale_generations`. Replace those servers and check the list again.
It includes startups that received the old value but have yet to report
back. Revoke the old credential at its issuer when the switch is complete.
Atoll cannot erase a copy a running process already holds.

`secret.delete` takes the same scope and name without `value`. Deletion
requires staff confirmation with `ops.production` even in development.
A writable world stays online if its node cannot start the replacement
or a required secret is missing when the rollout would drain it. A new start
that requires a missing secret fails before the server launches. Its timeline
names the secret and template. A deleted entry stays on the list until the
last generation that received it exits. Older backups can still contain it.

## Limits

- Adding a template requires a new Atoll build.
- For generated maps, edit marker coordinates in the game form. For a
  [saved Ghost House map](make-a-game.md#use-a-map-of-your-own), use
  **Markers, spawns and regions** in Maps and select the new save in Rules.
- Assets are not part of a project. Upload them in Studio.
- Game test reports have no performance numbers. Use a development profile
  for timings on a live server.

## Next

- [Try changes on a development server](dev-server.md) shows timings and hidden shapes.
- [Let players in](open-a-game.md) opens a tested build to your players.
- [Read the game host reference](../architecture/game-host.md) explains budgets and match cleanup.
