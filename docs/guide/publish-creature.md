# Publish a mob

At the end, a mob with your own model walks on your server. You need the role
**Administrator** or **Owner**, and a Blockbench project (`.bbmodel`) with its
textures inside.

## Make the model and the mob

1. [Upload the project](assets.md#upload-a-model-on-its-own).
2. In Studio, open **Content**, then **New**, and choose the kind **Model**.
   Under **Start with**, choose **From the asset library**, then your file. This
   is the body that moves.
3. [Publish](publish-content.md#publish-it) the model. Then open its **Technical
   details** and copy the **Content ID**. It starts with `cnt_`.
4. Choose **New** again, now the kind **Mob**. Paste the ID into **Model** and
   fill in the other fields:

   | Field | What it does |
   |---|---|
   | **Stats** | Health, speed and damage |
   | **Body** and **Hitboxes** | Where the mob touches the world, and where players can hit it |
   | **Goals** | What it does: attack, wander, look at players |
   | **Animations** | The names of the clips for standing and walking |
   | **Drops** | What it leaves behind. Each item is a Content ID too. |

   Leave out a bone or a clip that the model does not have. A wrong name stops
   the publication, and the check names it.
5. Publish the mob.

[Tern](../architecture/ai.md) can write the mob for you, if it is set up: choose
**Draft**, the kind **Mob**, the published model and the items it may drop. Then
describe the mob. If it should use a bone or a clip, write its exact name.

## Try it in the game

1. In **Content**, open **More actions**, then **Model editor**.
2. Under **Published mob**, choose the mob. You see its hitboxes on the moving
   model.
3. Under **Preview in game**, choose the server and a position on solid ground,
   such as `0.5, 64, 0.5` in the bundled lobby.
4. Choose **Spawn mob** and confirm.
5. To clean up, choose **Remove all of this mob**.

The bundled lobby is a platform of 9 by 9 blocks. A mob beside it falls out of
view.

If no mob appears, read the log of the server: it says why. Players see mobs
only with the resource pack of the network.

Mobs in the bundled lobby are gone after a restart. In a world that is saved,
they are saved with it. Mobs can also appear by themselves, on survival and
development servers. [Custom mobs](../architecture/mobs.md#spawn-rules) has the
rules and the limits.

## Without Studio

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
   removes your mobs again. [Operations](../architecture/mobs.md#operations) has
   both.
