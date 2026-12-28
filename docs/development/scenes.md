# Scenes

A scene plays privately for each viewer. [Publish a
scene](../guide/publish-scene.md) has a complete example and brings it onto a
server. This page has the rules for its fields and tracks. The schema is
`atoll.scene`, version 2.

## Positions, time and limits

Positions are offsets in blocks from the viewer's feet at the start, along the
world axes. To place the scene at a fixed point, add `"origin": [0, 64, 0]` next
to `tracks`. All positions then use that point as their origin. Angles are in
degrees, and 20 ticks are one second. The camera waits for chunks before moving,
so later cues can take longer. The server splits long moves into windows of at
most 59 ticks for the client to interpolate. Allow at least one tick for every
16 blocks horizontally, 16 vertically or 170 degrees of yaw. A wait of 30
seconds at 20 ticks per second ends the scene. The viewer's body stays in the
world.

Use up to 32 tracks, including at most one camera and one display track. Give
each track 1 to 4,096 cues with strictly increasing ticks from 0 through
`duration_ticks`. At the same tick, the first track in the list goes first. A
cancellation between cues prevents the next one, even at the same tick.

The Java client shows the fade as a black glyph from the pack, enlarged
on the title layer. The three times cover the screen, hold it and uncover
it. Their sum must be positive and the fade must end within the scene.
A title can use up to 80 characters across 32 spans, including translation
keys. The latest scene text returns after the fade. A later title from a HUD or
command takes precedence. Use particles with default options such as
`minecraft:flame`, with 1 to 1,024 particles per burst.

## Start a scene automatically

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

## Show temporary scenery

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

## Add a performer, sound or game event

Append any of these tracks to `tracks`. Replace the IDs with the
`entry_id` of a [rig](../guide/publish-creature.md) with a clip named `wave` and
of a [sound](sounds.md) in the same release.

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
the [game's `events`](kraken-games.md#lobby-parkour). If
several games in the release use the same component, all must declare it.
The viewer needs `atoll:menu.emit`. A cue outside a match or without
permission has no effect. Events cannot call operations or commands.

## Play or stop a scene

Run `pack.check` on the draft to catch missing clips. Review and publish
as for an item. Wait for the instance to run the release and the viewer
to apply its pack.

Both operations require `instance.console` and `players.read`. An owner has
both. An admin needs a role with `players.read` as well. Plan and apply
`scene.play`. Take the instance and generation from `instance.list`, use the
scene's permanent `entry_id` and supply one to four distinct [player
UUIDs](../api/README.md#give-items-and-open-menus) on that instance. Replace the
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
