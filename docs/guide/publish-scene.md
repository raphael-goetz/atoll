# Publish a scene

Players will see a six-second welcome scene when they join. Each player
gets their own moving camera, message and particles.

**You need** an **Administrator** or **Owner** account and a terminal.
Open **Content** in Studio. Choose **Install built-in types** if offered.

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

6. In Studio, open **Content** and choose the scene. You can now change it in
   the form.

## Start a scene automatically

1. In the scene form, open **More options** → **Add starts**.
2. In the new section, choose **More options** → **Add arrival**.
3. Set **Arrival (optional)** to `always` for the first test.
4. Wait for **Saved** before publishing.

| Setting | When the scene plays |
|---|---|
| **Arrival**, `always` | Each time the player arrives and loads the pack |
| **Arrival**, `once` | Once per player for this scene |
| **Enter** | When the player enters the map region with the given ID |
| **Interval** | At random times between two limits on the server clock, for idle viewers |

Automatic scenes must be `skippable` under **Cancellation** and last
at most 400 ticks (about 20 seconds). Players can sneak to stop one.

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
Check that you published the arrival setting and chose `always`
if you have already seen the scene.

[Play or stop a scene](../development/scenes.md#play-or-stop-a-scene)
explains how to show it to just one player.

## Next

- [Scene settings](../development/scenes.md) explains how to add scenery, characters and sound.
- [Go back to an earlier version](content-versions.md) restores your previous scene.
