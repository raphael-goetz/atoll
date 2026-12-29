# Publish a mob

You'll publish a mob named Wolf and spawn it on a server to check its
model, movement and hitboxes, the areas players can hit.

**You need** an **Administrator** or **Owner** account and a Blockbench
project (`.bbmodel`) with its textures inside. Use a test server for cleanup.

## Make the model and the mob

1. Open **Content** → **New** → **Mob** and enter `Wolf`.
2. Choose a model, or open **Upload a model**. Choose a project from the
   library or open **Upload a new file** and upload your `.bbmodel`.
3. Choose **Create mob**. A new model saves with the mob in the same draft.
4. Set **Damage per hit** to 0 hearts for a harmless test. Under **Behaviour**,
   choose **Wanders around its home** and set the distance to 2 blocks.
   The mob tries the first behaviour first.
5. In **More options**, choose the standing and walking animations and adjust
   the body size. Open **Target 1** to fit the pink box to the model. The box
   determines where players can hit the mob. The body determines whether it
   fits through a gap.
6. To drop an item, choose **Add a drop**, pick the item and set the chance
   as a percentage. Leave **Where it appears** empty for manual spawning.
7. Wait for **Saved** and [publish the changes](publish-content.md#publish-it).

If a check names a missing bone or animation, choose one from the model
or leave it out. You can also ask
[Tern](tern.md) for a draft using your published model and chosen drop items.

## Try it in the game

1. Join your test server in Minecraft and accept the resource pack.
2. In **Content**, open the published Wolf and check its pink targets.
3. Choose **Spawn it in the game**. The server uses its published version.
4. Choose **Server**.
5. Enter **Position (x, y, z)** on solid ground. Try `0.5, 64, 0.5` on
   the original lobby's 9 × 9 platform.
6. Choose **Spawn Wolf**.
7. Confirm with **Spawn mob**.

**It worked if you see Wolf at the chosen spot.** If nothing appears,
check the server log and the resource pack. A mob beside the platform
will fall out of sight.

> **Careful.** **Remove every Wolf** followed by **Remove all of this mob**
> removes every mob of this kind on the selected server, including ones
> spawned by others. An **Owner** must confirm.

Lobby mobs disappear after a restart. In a saved world, they persist.
Survival and development servers also support [automatic spawning](../architecture/mobs.md#spawn-rules).

## Without Studio

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

[Sign in](terminal.md#sign-in-and-run-an-operation). Replace `net_...` with
your network ID and the example names with the ones in your model. The JSON
below includes a melee attack and a drop, unlike the harmless test above.

1. Upload the project. The answer has its `hash`.

   ```sh
   atoll ops upload wolf.bbmodel --path mynetwork:models/wolf.bbmodel --scope '{"network":"net_..."}'
   ```

2. Create a draft with `kraken.draft.create`. Add this to it with
   `kraken.draft.add`, the schema `atoll.rig` and version 1:

   ```json
   {"model": {"path": "mynetwork:models/wolf.bbmodel", "hash": "<hash from the upload>"}}
   ```

3. Add the mob with the schema `atoll.mob` and version 1. The `model` is the
   `entry_id` from step 2.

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
     "animations": {"idle": "idle", "walk": "walk"},
     "drops": [{"item": "<entry_id of an item>", "min": 1, "max": 2, "chance": 0.5}]
   }
   ```

4. Publish the draft. `mob.spawn` puts the mob on a server and `mob.clear`
   removes all matching mobs on that server. [Operations](../architecture/mobs.md#operations) has
   both.

## Next

- [Upload models](assets.md) explains how to replace a file.
- [Publish a scene](publish-scene.md) introduces a short arrival sequence.
