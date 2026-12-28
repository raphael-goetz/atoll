# Publish a scene

A scene is a short film that each player sees alone: the camera moves, text
appears and particles fly. At the end, players see one when they join your
network. You need the role **Administrator** or **Owner**, and a terminal.

## Write the scene

This example lasts about six seconds. It moves the camera around the player,
shows a title and ends with a fade.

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

`tick` is the time: 20 ticks are one second. Positions are blocks from the feet
of the player, and angles are in degrees.

## Put it into Studio

Replace `<network>` in each command with the ID from
`atoll ops call network.list`.

1. Sign in and create a draft. The answer has a `draft_id` and an
   `edit_version`.

   ```sh
   atoll auth login --handle your-sign-in-name
   atoll ops call kraken.draft.create --review --scope '{"network":"<network>"}' \
     --input '{"environment":"dev","name":"Welcome"}'
   ```

2. Save this as `scene.json`. Put the example in place of `...`, and use the two
   values from step 1.

   ```text
   {
     "draft_id": "<draft_id>", "expected": <edit_version>,
     "key": "demo:welcome", "schema": "atoll.scene", "version": 2,
     "payload": ...
   }
   ```

3. Add it to the draft.

   ```sh
   atoll ops call kraken.draft.add --review --scope '{"network":"<network>"}' --input @scene.json
   ```

4. In Studio, open **Content** and choose the scene. You can now change it in
   the form.

<a id="start-a-scene-automatically"></a>
## Say when it starts

In the form of the scene, open **More options** and choose **Add starts**. Then
add one or more of these:

| Field | The scene plays |
|---|---|
| **Arrival**, `always` | Each time a player arrives |
| **Arrival**, `once` | At the first visit of a player to the network |
| **Enter**, with the name of a region of the map | When a player walks into the region |
| **Interval** | Again and again, for players who do nothing, after a random time between two limits |

A scene that starts by itself needs `skippable` under **Cancellation** and can
last 20 seconds at most. Players sneak to end it. `/pictures off` switches such
scenes off for a player on this server, `/pictures on` switches them on again.

## Publish and watch it

1. [Publish the scene](publish-content.md#publish-it). The servers restart with
   it.
2. Join the network and accept the resource pack. With **Arrival** the scene
   starts.

To start a scene for one player, or to stop it, use the operations in
[Play or stop a scene](../development/scenes.md#play-or-stop-a-scene).

A scene ends if the player dies, changes servers or if you publish other
content. The camera, the title and the sound then go back to normal.

[Scenes](../development/scenes.md) has the limits and the other things a scene
can show: scenery, moving characters and sounds.
