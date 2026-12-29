# Make a game

Start from a template, change its values, let bots test it and publish it. No
compiler, network connection or AI model is needed. If you want your own rules,
[write the code yourself](#with-your-own-code).

Choose one of four templates.

| Template | Game |
| --- | --- |
| `capture` | Two teams fight for a hill. The first to reach the target wins. |
| `ring` | Two teams push each other out of a ring, best of several rounds. |
| `parkour` | A course with checkpoints. The fastest run wins. |
| [`ghost-house`](ghost-house.md) | Escape a haunted manor alone or with friends, or play the ghost. |

Release archives carry all four components. From source, run
`cargo xtask games` once and start Atoll in the repository.

## In Studio

### Make it and open it

1. Open **Games** and press **New game**. Choose a template, give the game a
   name, say how many players it needs and press **Make the game**. Atoll
   builds the game with its map, and bots play a first test. Players see
   nothing yet.
2. When the bots are done, press **Open to players**. One dialog shows the
   address and the number of players per round. After your yes, Atoll publishes
   the game and opens its room.

If a check fails, the page shows which one. Change the rules, press **Save
rules** and then **Test with bots**.

### Change it later

1. Change a number, a kit or a name under **Rules**. A field that cannot work
   says what it accepts as soon as you leave it.
2. Press **Update for players** in the head of the game. One dialog lists what
   changes, such as "Runs per player: 2 → 3".
3. Press **Update**. Atoll saves the rules, lets the bots test them, publishes
   the new version and starts it. The head shows where it is and ends with
   "Players have version 2". Rounds in progress finish as they are.

You can look at other pages while this runs. If you close Studio or reload it,
the update ends after its current step. The game then shows how far it got, and
**Update for players** goes on from there. A version that passed is not tested
again.

The update stops, and players keep the version they have, when

- the bots find a problem. The page names the check that failed.
- somebody else changes the game in the meantime.
- the next step needs a permission you do not have, or an approval. The page
  says who can go on.
- the new version does not start.

If the draft also holds something that does not belong to the game, the dialog
names it, because publishing takes the whole draft.

### Take single steps

The "…" menu of a game has the steps one by one: **Test with bots**, **Publish
only**, **Try it yourself** and **Open an earlier version**. A game that you
published only keeps its earlier version for players until you press **Update
for players**. **Try it yourself** starts a private copy in the server group
`game-hill` for a game with the key `hill`.

To let players choose the game in the lobby, use its group ID in a
[lobby menu](menu-actions.md#set-it-up).

A test counts only for exactly what it tested. After any change to a kit, a
rule, the map or the component, publishing is refused until a new test passes.

## The five levels

| Level | Passed means |
| --- | --- |
| Definition | The entries are valid and fit together. |
| Build | The pinned component is there and belongs to the definition. |
| Startup | A server started a round with it. |
| Playability | Bots reached the objective. The other script ended with the named opponent winning or, if none was named, a draw. Replays agreed. |
| Release | All of this holds, and the draft can be submitted. |

A game that starts but cannot be won passes startup and fails playability. If
a limit ended the test, the report names it.

The test runs in a world of its own that is deleted afterwards. It gives no
rewards and stores no results. Scaffolded development games store results
as `dev.<key>`. Development results never count toward released game bests,
even when a template uses the released name. Atoll does not pay out
rewards yet, on any server.

## On the command line

Every step is an operation, so REST and MCP clients use the same names.

A game belongs to one network, so each command names it with `--scope`.
`atoll ops call network.list` shows the ID.

```sh
atoll ops call game.template.list --scope '{"network":"<id>"}'
atoll ops call game.scaffold --review --scope '{"network":"<id>"}' --input \
  '{"template":"capture","key":"hill","name":"Hill","values":{"numbers":{"target":5}}}'
atoll ops call game.test --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.report --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.deploy --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.publish --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.launch --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
```

Values you leave out are the template's own, also when you scaffold the same
key again. `game.get` shows the values, problems, reports, builds and servers.
With an agent or API token, `game.scaffold`, `game.build.push`, `game.deploy`,
`game.launch`, `game.reload` and `game.rollback` stop at the plan until a
staff session confirms it with `plan.approve`. A draft made with a token also
needs the approval of a person before it is published.

To restore an older release, or to change a kit or an item of a game in another
Kraken draft, test the game with `"draft_id"` set to that draft. After an
update of Atoll, a game needs a new test before its next change is published.

## Let players in

`game.launch` opens the newest publication of the game that Kraken has not
withdrawn. Newer edits stay in the draft. The published build, map, light
setting and content must still match a passing test on this version of
Atoll. If a kit uses custom items, build and publish the Java pack for
that release first.

Check the release ID in the plan. The plan warns you when it skips a
withdrawn publication. You can open a release that is **still on trial**.
The plan shows `on_trial: true` and explains the risk. If Kraken withdraws
the release, the lobby stops sending players to it, but the game's own
address still leads to servers running that release. Launch another release
to replace it. If the trial ends before you apply the plan, make a new plan.

For `hill`, the first launch creates the arena group `play-hill` in the
lobby's environment. With several lobbies, choose one in `queue.settings.set`.
Launch uses the configured lobby or the group named `lobby`, then falls back
to the one environment shared by all lobbies.

As soon as the game is open, players reach it with `/play hill` from
[any lobby or game](lobby.md). They read the `name` that the game had when you
opened it, without formatting codes and cut after 32 characters. The plan of
`game.launch` shows this name. A later change of it stays private until you open
the game again.

The answer gives you a **group ID** and a waiting room host. To lead players
there from a menu as well, put the ID in the network settings entry behind a
[transfer action](menu-actions.md#set-it-up).
Players can click in the lobby, wait, play and click again after the round.
For a direct connection, point a host at the proxy and set that host in
`queue.settings.set`. The default `play-hill.localhost` is for local play.

The room uses the game's minimum and maximum player counts. The countdown
lasts two seconds and a full room starts immediately. Choose a smaller
roster within the published limits or a different countdown like this.

```sh
atoll ops call game.launch --review --scope '{"network":"<id>"}' \
  --input '{"key":"hill","room":{"minimum":2,"capacity":4,"countdown_seconds":10},"replicas":2}'
```

Managed rooms take up to 16 players per round. The plan shows the separate
line limit as `queue_depth`. A launch leaves room for four rounds or 32
players, whichever is larger. Each party member joins the line separately.
The bundled proxy supplies neither ratings nor latency measurements, so
remove filters that require them before saving a room.

Each arena server runs one round at a time. The first launch starts one
server by default. Set `replicas` to 0 to start one on demand. Check
`placement.blocked` in the plan and `blocked` in the answer. A sleeping
group can keep its address even when no node can start a server for the
first players.

Later launches keep the room host and, if you omit `replicas`, the group's
scaling policy. Supply custom room
sizes and countdowns again on each launch. To change the room rules, wait
for that room's tickets to clear.

Matches already running can finish on the previous build. Its room and
scaling policy stay in effect until the replacement passes its checks.
If replacement fails, automatic recovery skips withdrawn releases. If no
eligible earlier arena can start, recovery stops and tells you to use
`game.launch`.

Launch needs the same grants as deployment. Setting `replicas` also needs
`network.scale`, even when you set it to zero. Include `secrets` on each
launch that needs them. In Studio, use **Operations** to supply these names. Production
requires confirmation with `ops.production`. Changing shared queue settings
also requires it when any environment in the network is marked production.

With `network.read`, `game.get` shows the current revision, content release
and state under `development` and `live`. A development build can run without
a content release. The top-level `release_id` is the latest publication, so it
can differ from `live.release_id`. To go back, run `game.launch` with
`{"key":"hill","release":"<earlier release ID>"}`. You cannot open a withdrawn
release by naming it, even to go back. If all the recorded publications were
withdrawn, test and publish again. The same group and lobby route stay in
use. Atoll remembers the last 20 published game definitions.
For versions published before this feature, the matching test report must
still be available.

### Try a development build

`game.rollback` rolls back development only. The first
[Ghost House](ghost-house.md) development deployment includes a test room.
For other templates you can set up a [test room by hand](../architecture/game-host.md#delivery-and-durable-results)
using the top-level `group_id` from `game.get`.

New development groups run the `dev` distro. Players in a match are in Survival
there, as on an `arena` server, and nothing spawns unless the game does it.
Outside a match they are in Creative. Redstone, water and light can
[differ from an arena](../architecture/distros.md#development-sessions).

For dark rooms and lamps that light up when the game changes a block, choose
**Light → As on the map** in Studio or set `"dynamic_light": true` in the
`values` of `game.scaffold`. Test and deploy the game again. The bot arena
follows this setting too. Ghost House selects it by default. Other templates
start with **Always bright**. Dev already uses [the map's light](../architecture/distros.md#dynamic-lighting).
Without a map or any saved overworld chunks, a match stays bright on both
Arena and Dev, whichever option you choose.
A lit match loads the whole map before anyone joins. Keep all stored overworld
chunks within a **24 by 24 chunk** rectangle. Gaps and distant edits count
toward the limit. The deployment plan checks the selected revision.

The scaffolder refuses to deploy when the environment `dev` is marked as
production. An idle server stops after 30 minutes by default. With a managed
test room, join its address to wake the game. While the group sleeps,
`game.get` shows `waiting`. If you deploy again while it sleeps, the next
visitor starts the new build.

Without a managed room, use `group.scale` with `replicas` set to 1 to try
the game again. If an older group stopped at a fixed count of zero, use
the same command once to reopen it. Deploying a build preserves that
zero. See [Development sessions](../architecture/autoscaling.md#development-sessions).

If a server is running, a deployment or rollback starts the new server beside it.
`atoll up` reserves ports for several servers automatically. If you see
`Placement blocked`, check the reason before retrying. A replacement needs
a free port and room for its startup CPU and memory while the old server
is still running. Use `network.resources.set` or `node.resources.set`
to change the limits and `node.ports.set` to add ports while the
network runs. At the next start you can also
add a range with `atoll up --game-ports 25600-25631`. See
[More servers on one machine](publish-content.md#more-servers-on-one-machine).

## With your own code

Do not build a stranger's project: like every Rust build, it can run any code
in it as you.

You need Rust with the target `wasm32-wasip2`. Atoll never compiles on the
server. Your own cargo does, on your machine.

```sh
atoll game new hill --template capture
cd hill
atoll game build .
atoll game check .
atoll game push . --key hill --scope '{"network":"<id>"}'
```

- `new` writes the template's source to `src/lib.rs`, the SDK with its bindings
  to `sdk/`, and `game.json` with the settings of a local test and the suite.
  You can use the starter code, SDK and WIT bindings under MIT or Apache-2.0.
  The project includes `sdk/LICENSE-MIT` and `sdk/LICENSE-APACHE`.
- `build` prints the digest of the component. The first build downloads
  `wit-bindgen`.
- `check` plays the suite on your machine, with the limits of `game.test`.
  `cargo test` does both. A broken objective or a timer that outlives its round
  fails it.
- `push` uploads the component. The host checks its digest, size and interface
  and starts it, once for the plan and again when you apply it. Then it is the
  development build of the game `hill`, which has to exist already. A component
  has at most 8 MiB. The push plan and local check list imported interfaces
  missing from your grants. Test the build again before you publish.

With `push`, your suite replaces the template's. The plan shows both, and the
report marks yours with `"suite": "author"`. It proves only what you chose to
ask. On the network the settings come from the game's entries. Use settings in
`game.json` for local tests.

## Give players something to do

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

For example, to let the holder of a stick step forward, grant `positions`,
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

To try the chase locally, start a project with `atoll game new chase --template
parkour`. Replace `src/lib.rs` with the chase example above, put the following
in `game.json`, then run `atoll game build .` and `atoll game check .` in the
project.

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
without a winner. Virtual bots walk through empty space. Block queries see
air and up to 65,536 blocks written by the game. A push moves the bot once
and each permitted hit deals one point. The objective also runs with real
bots on the map, where reach, weapons, terrain and physics matter. Check
the timeline for the recipients of messages, sounds, screen text and props.
It also shows guest log lines, denied grants and effects the host could
not deliver. On a running arena, an operator can use `game log <match>`
in the server console to print up to 256 lines. The server keeps the
final logs of the last 16 detached games until they are displaced or
the server stops.

For a fast Rust unit test on your machine, use
`atoll_game_sdk::play::MockGame::<MyGame>::create(info)` with a `MatchInfo`.
Call `player_joined` and `round_started`, set query answers such as
`game.mock().positions` and deliver an event with `game.on_input(event)`.
Assert the ordered `play::Action` values from `game.mock().take()`. Set
`game.mock().refuse_next.set(Some(HostError::Denied))` to test a refusal.
The [mock](../../crates/atoll-game-sdk/src/play.rs) records requests.
Run the suite to check grants, budgets and server behaviour.

## Try a build without restarting the server

After `atoll game push`, use `game.reload` on a running `dev` server. The game
must use the same world and server runtime. Use `game.get` to find the group
and `instance.list` to find its current instance ID and generation.

```sh
atoll ops call game.reload --review --scope '{"network":"<id>"}' --input \
  '{"network_id":"<id>","group_id":"<group>","instance_id":"<instance>","generation":1,"key":"hill"}'
atoll ops call dev.profile.get --scope '{"network":"<id>"}' --input \
  '{"network_id":"<id>","group_id":"<group>","instance_id":"<instance>","generation":1}'
```

Replace the placeholders and generation in both commands. The first queues
the change. Check the second until its `sequence` matches the first. On
success, `accepted` is true and `build` shows the component for new matches.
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
Groups created with the earlier `arena` distro still use rollouts.

## Give a game a service secret

Only grant credentials to a game, server build and node you trust. A game
that can read a credential can deliberately disclose it through gameplay.
Use a separate credential for each service and deployment environment.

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
   Omitting `secrets` grants nothing, including when you use **Deploy to
   development** in Studio. A rollback restores that build's grants.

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
- Markers are numbers in the form. The map browser shows the map but does not
  move them.
- Assets are not part of a project. Upload them in Studio.
- Game test reports have no performance numbers. Use a development profile
  for timings on a live server.
