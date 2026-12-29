# Publish a scene

Players will see a six-second welcome scene when they join. Each player
gets their own moving camera, message and particles.

**You need** an **Administrator** or **Owner** account.
Open **Content** in Studio. Choose **Install built-in types** if offered.

## Create the scene in Studio

1. Choose **New** → **More kinds** → **Scene**. Name it **Welcome aboard!**
   and press **Create scene**. It starts as a six-second title that players
   can skip. Change **Length** in steps of 0.05 seconds.
2. Under **Add to the timeline**, choose **Move the camera**. The first
   position is two blocks east and two blocks up from the player.
   Choose **Repeat at a later time**. At 1 second, set X, Y and Z to
   1, 3 and 2, turn to 135 degrees and tilt to 20 degrees.
3. Repeat once more. At 5 seconds set the position to −3, 2 and 0,
   turn to 270 degrees and tilt to 10 degrees.
4. Add **Scatter particles** at 1 second and **Fade to black** at 4.75
   seconds. Use the timeline buttons to return to any track and time.
   Open **More options** to reorder tracks or change the starting point.
5. Continue to [Start a scene automatically](#start-a-scene-automatically).

## From a terminal instead

The next two sections show how to create a similar scene from a file.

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

Each `tick` is one step on the server clock. At normal speed, 20 ticks
take one second. Positions are in blocks from the player's feet. Angles
are in degrees.

## Put it into Studio

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. Replace `your-sign-in-name` and sign in.

   ```sh
   atoll auth login --handle your-sign-in-name
   ```

2. Run `atoll ops call network.list`. Copy the network ID for `<network>` below.
3. Create a draft. Keep the `draft_id` and `edit_version` from the reply.

   ```sh
   atoll ops call kraken.draft.create --review --scope '{"network":"<network>"}' \
     --input '{"environment":"dev","name":"Welcome"}'
   ```

4. Save the following file as `scene.json`. Replace `<draft_id>` with
   the draft ID. Use the latest `edit_version` as the number after
   `"expected"`. Replace the empty `{}` after `"payload"` with the whole
   scene above, including its outer braces.

   ```json
   {
     "draft_id": "<draft_id>", "expected": 0,
     "key": "demo:welcome", "schema": "atoll.scene", "version": 2,
     "payload": {}
   }
   ```

5. Add the file to the draft.

   ```sh
   atoll ops call kraken.draft.add --review --scope '{"network":"<network>"}' --input @scene.json
   ```

6. In Studio, open **Content** and choose the scene to edit its timeline.

## Start a scene automatically

1. Open **More options** → **When it starts**.
2. Set **When the player arrives** to **On every visit** for the first test.
3. Wait for **Saved** before publishing.

| Setting | When the scene plays |
|---|---|
| **On every visit** | Each time the player arrives and loads the pack |
| **Only on the first visit** | Once per player for this scene |
| **Choose a map or region** | When the player enters the selected region. You can also limit starts to one map version |
| **Play at intervals for idle players** | At random times between two limits on the server clock |

For automatic scenes, set **Who can skip it** to **Players can sneak to
skip** and keep **Length** at 20 seconds or less.

## Publish and watch it

1. [Publish the scene](publish-content.md#publish-it).
2. Join the network in Minecraft.
3. Accept the resource pack.

**It worked if the camera moves and you see “Welcome aboard!”** The
camera returns to normal at the end. Dying or switching servers ends
the scene. Publishing with an unchanged Java resource pack can leave
a scene playing.

If nothing happens, try `/pictures on` and rejoin. The command
`/pictures off` turns off automatic scenes for you on this server.
Check that you published the arrival setting and chose **On every visit**
if you have already seen the scene.

[Play or stop a scene](../development/scenes.md#play-or-stop-a-scene)
explains how to show it to just one player.

## Next

- [Scene settings](../development/scenes.md) explains how to add scenery, characters and sound.
- [Go back to an earlier version](content-versions.md) restores your previous scene.
