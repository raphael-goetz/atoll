# Publish, and it is on your servers

On a network started with `atoll up`, the bundled lobby follows the
default Kraken environment, `dev`. Whatever you publish there reaches the
lobby on its own. You never type a release ID or a hash.

## Publish a custom item

`atoll up` installs the built-in schemas in its network at startup. In
another network, a staff member with `content.read` and `cms.review` can
choose **Install built-in types** in Kraken CMS. To install just the pack
schemas, plan and apply `kraken.schema.install_packs` with `{}` in the
network's scope. It includes items, blocks, furniture, fonts, HUDs, rigs, mobs, sounds, sound
emitters and [scenes](#publish-a-scene). Menus, NPCs and holograms use
`kraken.schema.install_interactions`. Repeating a call is safe.

1. In Studio, open Kraken and create a draft in `dev`, or call
   `kraken.draft.create`.
2. Add an item (`kraken.draft.add` with the `atoll.item` schema) with its
   material, model and name.
3. Request review: `kraken.review.request {draft_id, expected}`, where
   `expected` is the draft's `edit_version`. In `dev` the answer already has
   the status `approved` and a `candidate`. The request builds the resource
   pack once to check it. It is refused, with the entry and the file, if a
   file is not in the asset library or a bone or clip does not exist.
4. Publish that candidate: `kraken.release.publish {draft_id, candidate}`.

`dev` and `staging` need no approval for a draft made by a staff member.
`production` needs one from somebody other than the author: the status stays
`in_review` until that person calls `kraken.review.approve`. A draft made
with an agent or API token, for example by an AI client, needs a person's
approval in every environment. This policy is part of the environment's settings, which
`kraken.environment.get` shows and `kraken.environment.configure` changes.

The controller builds and publishes the Java pack when needed. It then
publishes a template revision and rolls it out to the group. The first
release replaces the vanilla server. For your next edit, try changing the
item's name or model while somebody holds it. Keep the same base material
and cooldown group. Do not build a custom item on a bundle, because the
contents are not kept.

## Name and picture in the server list

In Studio, open **Settings**, then **Joining**. The page draws your network
the way the server list of the game shows it now. Choose **Change name and
picture** (or **Add a name and a picture** the first time), type a name and a second line, and
choose any PNG. Studio cuts it to a square and scales it to 64 × 64 pixels.
**Show it to players** checks the change, publishes it to `dev` and waits
until the proxy shows it. Unpublished work in Content stays where it is. The
page tells you if some of it changes the same texts.

- Languages, colours, the maintenance text, the refresh time and the shown
  number of places stay as they are. Lines with colours, languages or live
  values such as `<online:int>` can only be edited in Content. You can still
  change the picture.
- If the network has only an `atoll.motd` entry, the first change here creates
  an `atoll.server_list` entry with its lines. The old entry stays published,
  but the proxy no longer shows it. From then on the list shows the number of
  places that is written in the new entry.
- Without the right to publish, or if `dev` requires approvals, the button
  says **Ask for approval** and the result links to the review. If you change
  something else while your request waits, the form starts from that request
  and takes its place.
- Lobbies take the change in play. The very first publication of a network
  starts its lobby again, and servers with a map or a match are replaced as
  for any other release. The page says so before you press the button.

## What players see during a live update

Update the control plane, nodes and game servers together.

On a compatible release players who load the new pack stay on the same
server. They keep their position and inventory. Keep the same explicit cooldown group
to preserve a running cooldown across model changes. The server changes all its
definitions together between ticks. Each player gets an offer in play if
the pack changed. A balance change with the same pack needs no download.
Players can finish loading at different times.

- A held item keeps its identity. Its name and appearance update when the
  player has the pack it needs. An item whose definition disappeared stays
  in the inventory as an inactive fallback. Restoring a compatible
  definition brings it back. Worn armor stays on its owner without giving
  protection. Stored and dropped items update when a player moves or picks
  them up.
- Open menus and conversations close. Open them again for the new text
  and actions. NPCs stay in place. HUD layers redraw, with text fallbacks
  while icons are unavailable.
- A placed stool stays where it is. Someone sitting on it keeps their seat
  until they stand. The next rider gets the new height. Living mobs keep
  their health and use the new drops when they die.
- Emitters start on the new schedule as each player becomes ready.
  A long sound triggered by a block can keep playing after the switch.
  You can repaint a rig by changing its texture bindings while the same
  actor keeps moving.
- Only your own inventory waits for your pack. What other players hold,
  wear or drop changes at the switch, so until your pack is ready you can see
  a missing model on their equipment or on the ground.
- If the new definition has a lower stack limit or durability, stacks that are
  larger or more worn become inactive. They keep their count and wear, and
  work again once a release allows them.
- A running scene ends at the switch. Its viewer gets their camera, title and
  sound back and can start it again from the new release. A change to a scene
  itself needs a new server.

Kraken packs are required. If a player declines, the download fails or
it times out during play, the proxy moves that player to the waiting room
and asks them to reconnect. If the waiting room is unavailable, the player
disconnects. See [pack behavior](../architecture/pack-hosting.md#declining-during-play).

Check **Releases** in Studio for the release each server has applied and
the reason for a replacement. In the API, compare `instance.list` fields
`content_release`, `runtime.release` and `generation`. A live update keeps
the same generation. `group.get` shows `rollout.strategy` and `rollout.reason`.

A change such as adding a custom block requires a new server. The whole
release then takes the [replacement path](../architecture/rollouts.md).
Lobby players move to another lobby. A writable world restarts in place.
A match in progress keeps its original release and pack. See the
[complete list of live changes](../architecture/content-delivery.md#which-changes-are-live).

Menus, kits, rewards, games and NPCs can refer to your items, blocks,
fonts and HUDs, and games to your mobs. An entry that refers to a definition
of your own schemas keeps the whole release off your servers. `group.get`
then names the entry under `content.blocked`.

For your own audio, publish an `atoll.sound` with its recording and an
`atoll.sound_emitter` that places it in the same draft. For a built-in
Minecraft sound, publish the emitter alone with the event name and estimated
length. The lobby plays it on schedule. See [Sounds](../development/sounds.md).

Furniture needs an item that places it: publish both in one draft and name the
item in the `atoll.furniture` entry. Players place it on a server with a
writable world, such as survival. The lobby has none. Owners and
administrators can list the placed pieces with `furniture.list` and plan their
removal with `furniture.remove`, which an owner confirms. If you drop an entry
from a release, its pieces stay as invisible solid blocks until somebody
removes them. See [Placed furniture](../architecture/furniture.md), also for
the limits per player, chunk and world.

## Hand it to a player

In Studio, open the published item or block and use **Give it to a player**
under the preview. Enter the player and an amount, and choose a server if
several run the release. A player's name needs the grant `players.identity`.
Without it, enter the UUID.

From a script or the CLI, use the operations.
`item.deliver` puts one stack into the inventory of an online player. It
takes the network, group, instance, its `generation`, the `release`, the
player's UUID as `player`, the item's permanent ID as `id` and a `count`.
`item.engine.list` shows the IDs of the items on an instance.

- A count above the item's stack size is refused with "Count is outside this
  item's stack limit".
- The receipt only says that the delivery is queued. Call
  `item.delivery.get` with its `request` ID. `delivered` means that the stack
  is in the first empty slot, where the hotbar comes first.
- **A replaced lobby starts every player with an empty inventory.** The lobby
  distro does not save player data, so a delivered item is gone after the
  next replacement. Live updates keep the inventory.

`menu.open` opens a menu for an online player. It takes the same instance
fields without the release, the UUID as `player` and the menu's permanent ID
as `menu`. The items that the menu uses as icons must be in the same release.
The answer says `queued`, not opened: a refusal by the server is a warning in
`instance.logs`. A player who is not on that instance is refused at once.

### Find the player's UUID

`player.lookup` returns a reference (`pref_…`). Item delivery, menus and
scenes need the UUID. `player.resolve` returns it in the field `player` for
anyone who has joined the network:

```sh
atoll ops call player.resolve --input '{"name":"Player1"}' \
  --scope '{"network":"<id>"}'
```

It needs the grant `players.identity`, which the roles `owner` and
`duty.identity` hold, and a staff session. API and agent tokens cannot call
it. Without a network in `--scope`, all `player.*` operations are refused and
`atoll ops list` leaves them out. Its last line says how many operations are
missing and which `--scope` shows them.

With real accounts this is the Mojang UUID. Under `--offline-dev` it is the
offline UUID that Minecraft derives from the name, including its upper and
lower case.

### Call operations from a script

Sign in once and reuse the session. An account has five sign-in attempts,
and one comes back every 12 seconds. After that `auth.login` answers
`rate_limited` with "Too many login attempts".

## Publish a custom mob

A mob needs two entries: the animated model (`atoll.rig`) and the mob
(`atoll.mob`) that stands on it.

1. Upload the Blockbench project, see [assets](assets.md):
   `atoll ops upload wolf.bbmodel --path mynetwork:models/wolf.bbmodel --scope '{"network":"net_..."}'`.
   The answer has its `hash`. Embed the textures in the project.
2. If your network does not have the schemas yet, a reviewer calls
   `kraken.schema.install_packs` once.
3. In a draft, call `kraken.draft.add` with the schema `atoll.rig`, version 1:

   ```json
   {"model": {"path": "mynetwork:models/wolf.bbmodel", "hash": "<hash from the upload>"}}
   ```

   The answer has the `entry_id` of the rig.
4. In the same draft, add an entry with the schema `atoll.mob`, version 1:

   ```json
   {
     "model": "<entry_id of the rig>",
     "stats": {"max_health": 20, "movement_speed": 0.2, "attack_damage": 3},
     "body": {"width": 0.8, "height": 1.2},
     "hitboxes": [
       {"min": [-0.4, 0, -0.6], "max": [0.4, 1.0, 0.6]},
       {"min": [-0.3, 0, -0.3], "max": [0.3, 0.6, 0.3], "bone": "head", "damage": 2}
     ],
     "goals": [
       {"kind": "melee", "reach": 1.0, "cooldown_ticks": 20, "range": 16},
       {"kind": "wander", "radius": 8},
       {"kind": "look_at_player", "range": 8}
     ],
     "animations": {"idle": "idle", "walk": "walk"}
   }
   ```

   Leave `bone`, `idle` or `walk` out if the model has no bone or clip of that
   name. A wrong name stops the pack build. `pack.check` on the draft names it.
   For drops, add `"drops": [{"item": "<entry_id of an item>", "min": 1,
   "max": 2, "chance": 0.5}]`.
5. Request review, approve and publish as for an item.
6. Take `instance_id`, `generation` and `runtime.release` of a lobby from
   `instance.list` and call `mob.spawn` with the release, the mob's `entry_id`
   and a `position` on solid ground, for example `[0.5, 65, 8.5]`.
   The bundled lobby has only a platform of 9 by 9 blocks around `[0, 63, 0]`,
   and a mob beside it falls out of view. Use a server with a map or a flat
   world.
   `mob.clear` removes your mobs again, for good. Its plan says how many.

To look at a published mob in Studio, open **Kraken → Models** and choose it
under **Mob entry**: its hitboxes on the moving model, and its goals and drops
as a table. **Preview in game** on the same page spawns it on a server and
removes it again, in place of the calls in step 6.

`mob.spawn` answers as soon as the order is queued. If no mob appears, read
the instance log: it says why the server refused. Players see mobs only with
the resource pack of the release. Mobs on a read-only map, such as the bundled
lobby, are gone after a restart. In a writable world they are saved with it.

Tern in Studio can draft the mob for you: choose **Draft**, the kind **Mob**,
the model from step 3 and the items it may drop, then describe the mob. The
model entry must be released first. Name a bone or clip in the description if
the mob should use it. **Verify** in Tern checks a draft before you request
review and names the entry and field of each problem.

Mobs can also appear by themselves with `spawn_rules`, but only on the
survival and dev profiles. See [custom mobs](../architecture/mobs.md) for the
rules, the damage and the limits.

## Publish a scene

A scene plays privately for each viewer. Try this short camera move with
a title, a burst of particles and a fade. In a Kraken draft, add an
`atoll.scene` entry, version 2, with the key `demo:welcome`. Use the entry
form in Studio or `kraken.draft.add`. Use this as the entry's `payload`.

```json
{
  "duration_ticks": 120,
  "cancellation": "skippable",
  "tracks": [
    {"kind": "camera", "cues": [
      {"tick": 0, "value": {"position": [2, 2, 0], "yaw": 90, "pitch": 10}},
      {"tick": 20, "value": {"position": [1, 3, 2], "yaw": 135, "pitch": 20}},
      {"tick": 100, "value": {"position": [-3, 2, 0], "yaw": 270, "pitch": 10}}
    ]},
    {"kind": "text", "cues": [
      {"tick": 0, "value": [{"text": "Welcome aboard!"}]}
    ]},
    {"kind": "particle", "cues": [
      {"tick": 20, "value": {"particle": "minecraft:flame", "position": [0, 1, 0], "count": 7}}
    ]},
    {"kind": "fade", "cues": [
      {"tick": 95, "value": {"fade_in_ticks": 5, "stay_ticks": 5, "fade_out_ticks": 10}}
    ]}
  ]
}
```

Positions are offsets in blocks from the viewer's feet at the start, along
the world axes. To place the scene at a fixed point, add `"origin": [0, 64, 0]`
next to `tracks`. All positions then use that point as their origin.
Angles are in degrees. At 20 ticks per second this takes
about six seconds. The camera waits for chunks before moving, so later
cues can take longer. The server splits long moves into windows of at
most 59 ticks for the client to interpolate. Allow at least one tick for
every 16 blocks horizontally, 16 vertically or 170 degrees of yaw. A wait
of 30 seconds at 20 ticks per second ends the scene. The viewer's body
stays in the world.

Use up to 32 tracks, including at most one camera and one display track.
Give each track 1 to 4,096 cues with strictly increasing ticks from 0
through `duration_ticks`.
At the same tick, the first track in the list goes first. A cancellation
between cues prevents the next one, even at the same tick.

The Java client shows the fade as a black glyph from the pack, enlarged
on the title layer. The three times cover the screen, hold it and uncover
it. Their sum must be positive and the fade must end within the scene.
A title can use up to 80 characters across 32 spans, including translation
keys. The latest scene text returns after the fade. A later title from a HUD or
command takes precedence. Use particles with default options such as
`minecraft:flame`, with 1 to 1,024 particles per burst.

### Start a scene automatically

Add a `starts` object next to `tracks` in version 2. Existing version 1
scenes still work. With no `starts`, a game or an operator starts the scene.

A release can include **32 automatic scenes**. Each needs
`"cancellation": "skippable"` and can last at most 400 ticks (20 seconds).
Sneak to stop one. After it ends, even if you skip it, the server waits
200 ticks (10 seconds) before another region or interval scene can play
for you. Missed starts do not queue up. An arrival scene can still play
when you join. In a match world, the game controls playback and automatic
starts are off.

| Put in `starts` | When it plays |
|---|---|
| `"arrival": "always"` | Each time a player arrives and has loaded the world and pack |
| `"arrival": "once"` | The first such visit for each player and scene ID on the network |
| `"enter": "gate"` | When the player's feet cross into the map region named `gate` |
| `"interval": {"min_ticks": 1200, "max_ticks": 2400}` | Together for idle viewers on this server, after a fresh random delay of one to two minutes at 20 ticks per second |

Use one or more of these fields. Add `map_revision` to `starts` with the
64-character hexadecimal world digest to limit playback to that exact map.
The server skips starts while the viewer is busy. Arrival takes priority
over a crossing, then an interval. A player can disable automatic playback
on this server with `/pictures off` and restore it with `/pictures on`.

The network records a first visit before the scene starts, so skipping,
disconnecting or losing the reply cannot replay it on a different server.
Without a confirmed reply the scene stays off. Each player profile can
remember up to 1,024 different first-visit scenes. Export and erasure
include these records.

### Show temporary scenery

A `display` track shows up to eight pieces privately. Each cue replaces
the previous frame. An empty list or the end of the scene clears it.
Blocks keep their default state. An item uses the pack model of its
released `entry_id`. Set `head` to `true` for its worn transform.
Omit `brightness` for local light or choose a value from 0 to 15.
The picture has no collision and leaves the map and its baked light intact.

```json
{
  "kind": "display",
  "cues": [
    {"tick": 0, "value": [
      {"kind": "block", "block": "minecraft:black_concrete",
       "position": [0, 0, 0], "scale": [1, 3, 0.02], "brightness": 0}
    ]},
    {"tick": 60, "value": [
      {"kind": "item", "item": "<item entry_id>",
       "position": [0.5, 1.6, 0.4], "head": true, "scale": 0.625}
    ]},
    {"tick": 100, "value": []}
  ]
}
```

### Add a performer, sound or game event

Append any of these tracks to `tracks`. Replace the IDs with the
`entry_id` of a [rig](#publish-a-custom-mob) with a clip named `wave` and
of a [sound](../development/sounds.md) in the same release.

```json
[
  {"kind": "actor", "actor": {"kind": "rig", "id": "<rig entry_id>"},
   "cues": [{"tick": 0, "value": "wave"}]},
  {"kind": "sound", "cues": [{"tick": 5, "value": "<sound entry_id>"}]},
  {"kind": "event", "cues": [{"tick": 100, "value": "intro_done"}]}
]
```

Start each clip before the last tick so the actor has time to appear.
Each actor track creates a private model at the scene origin. Use
`"kind": "mob"` inside `actor` with a mob's ID to play a clip on its rig.
The model has no combat or drops. NPCs have no clips.

An event can signal the viewer's current match. Declare `intro_done` in
the [game's `events`](../development/kraken-games.md#lobby-parkour). If
several games in the release use the same component, all must declare it.
The viewer needs `atoll:menu.emit`. A cue outside a match or without
permission has no effect. Events cannot call operations or commands.

### Play or stop a scene

Run `pack.check` on the draft to catch missing clips. Review and publish
as for an item. Wait for the instance to run the release and the viewer
to apply its pack.

Both operations require `instance.console` and `players.read`. An owner
has both. An admin needs a role with `players.read` as well. Plan and
apply `scene.play`. Take the instance and generation from `instance.list`,
use the scene's permanent `entry_id` and supply one to four distinct
[player UUIDs](#find-the-players-uuid) on that instance. Replace the
sample generation and IDs below.

```sh
atoll ops call scene.play --plan --input '{
  "network_id": "<network>", "group_id": "<group>",
  "instance_id": "<instance>", "generation": 1,
  "scene": "<scene entry_id>", "viewers": ["<player UUID>"]
}'
```

Repeat the call with `--apply <plan ID>` in place of `--plan`. To end the
current scene for those viewers, plan and apply `scene.stop` with the same
input minus `scene`. Both operations check every viewer before queuing the
request. After a `queued` receipt, check `instance.logs` for a later rejection.

Press sneak to skip a `skippable` scene. Use `runtime_only` to disable
skipping. Starting another scene replaces the current one for that viewer.
Finishing, skipping, stopping, disconnecting, dying, transferring or
reloading the content releases the camera, actors, audio and title. A
scene does not resume when the viewer reconnects.

Each viewer has a separate camera. Shared cameras, recording, branching
and a visual timeline editor in Studio are unavailable.

## Roll back

Restore an earlier release in Kraken (`kraken.release.restore`), then
review, approve and publish it like any other release. The lobby
follows the new head back to the earlier content. The same compatibility
check applies in both directions. A compatible rollback happens live.
Players get the pack built for that content the first time.

You can also move only the servers with `group.rollout.begin` and an earlier
template revision. If that revision pins another release, the group stops
following its environment, so your rollback holds. The plan says so. Call
`group.content.set` when the group should follow again.

## Pin or follow

- `group.content.set` with `follow` set to an environment makes a group
  follow it. Use `production` for live servers and `dev` for testing.
  These are Kraken environments. A group in a deployment environment that
  needs staff approval cannot follow; roll releases out there by hand.
- A group with writable worlds, such as survival, needs
  `accept_replacement: true` as well. Incompatible publications disconnect
  players and restart those servers in place. A rollback leaves changes
  to the world intact.
- `group.content.set` without `follow` stops following. The group keeps
  the release of its current revision. Publish a template revision to pin
  another release by hand, or none to run vanilla.

A bundled lobby created by an earlier version starts to follow `dev` at the
next start of `atoll up`, unless you pinned a release on it by hand. Groups
you created yourself follow only after `group.content.set`.

## When something goes wrong

If the controller cannot use a release, for example because its pack does
not build, no server is touched. `group.get` shows the release and the
reason under `content.blocked`. Publish a corrected release, or call
`group.content.set` again to retry the same one. A release whose rollout
failed shows up there too. Short errors go away by themselves: the entry
says `retrying`, and the next attempt comes within five minutes.

If a live update fails verification or installation, the server keeps its
working release. The rollout asks any servers that already switched to
return to the previous release. Look for the reason in `group.get` and
the affected server's entry in `kraken.consumer.list`.
If a server misses the deadline for restoring the previous release,
`group.get` shows `restore_failed`. The unconfirmed servers drain.
Run `group.reconcile` after they exit to restore capacity.

A new server that cannot fetch or verify its release does not start. Its
status shows `failed` with a reason such as `content_unavailable`, and
during a rollout the previous lobby keeps serving. If you stop Atoll in
the middle of a rollout, the next start restores the previous lobby and
then begins the rollout again. A server that restarts
while the control plane is away reuses the release it already verified.
See [Content on deployed servers](../architecture/content-delivery.md) for
the details.

## More servers on one machine

Leave room for the replacement to start while the old lobby still serves
players. The minimum [all-in-one settings](installation.md#size-an-all-in-one-host)
fit a lobby, two games and one replacement with the bundled profiles.
Both the network and the node must have room for these reservations.

| What the planner counts | Thousandths of a CPU | Memory (MiB) |
|---|---:|---:|
| Three running servers (half a CPU and 512 MiB each) | 1,500 | 1,536 |
| One server starting | 1,000 | 1,024 |
| Headroom for other work | 500 | 256 |
| Total | 3,000 | 2,816 |

These are planning reservations. Actual memory use can be higher. A server
keeps its reservation until the node confirms it has exited.

If a release waits for space, look for **Placement blocked** in Studio's
**Server groups** or **Give**, or in `content.blocked` from `group.get`.
With network read access you can see which limit was reached. Free a slot
by stopping a server, or raise the limit if the host can handle the load.
When `retrying` is true the controller tries the release again automatically.

Use `network.list` and `node.list` to find the IDs and current values. With
`network.write` you can change either limit without restarting. This example
sets both to eight CPUs and 12 GiB, including headroom. Review each plan
before applying it. If a smaller limit would displace a server, the error
gives the minimum that fits.

```sh
atoll ops call network.list
atoll ops call node.list --input '{"network_id":"<network>"}'
atoll ops call network.resources.set --review --input '{
  "network_id":"<network>",
  "budget":{"cpu_millis":8000,"memory_mib":12288},
  "headroom":{"cpu_millis":500,"memory_mib":256}
}'
atoll ops call node.resources.set --review --input '{
  "network_id":"<network>","node_id":"<node>",
  "capacity":{"cpu_millis":8000,"memory_mib":12288},
  "headroom":{"cpu_millis":500,"memory_mib":256}
}'
```

Each server also needs a port. On first start `atoll up` asks the system for
one loopback port per 512 MiB after headroom, with a minimum of four and a
maximum of 32. The next start expands an old pair of individual ports and
keeps any ranges you added. If a port is already in use before launch,
the node looks for a free one in its pool.

To add ports now, pass the complete list of ranges to `node.ports.set`.
Keep every port still assigned to a server. To add a range at the next
start, use `atoll up --game-ports 25600-25631`.

## Lobby commands

Servers run with the settings of their template's
[distro](../architecture/distros.md). The lobby and arena distros register
no built-in game commands. The console answers `list` and `say <message>`.
Use [scene operations](#play-or-stop-a-scene) to control playback.
