# Make a game in Studio

You'll make a game from a template, watch bots test it and open it to
players. You can change the rules later while people finish their rounds.

**You need** [Atoll running](quickstart.md) and a Studio account that can
make and publish games, such as **Owner**. From source, run
`cargo xtask games` once and start Atoll in the repository. An archive
already includes the four templates. Using them needs no compiler,
external service or AI model.

## In Studio

1. Open **Games**.
2. Choose **New game**.
3. Pick a template. **Parkour** is already picked, and you can play it alone.

![Capture shows two flags, Ring shows an arena and Parkour shows a path of steps](../../crates/atoll-site/pictures/studio-new-game.webp)

These three cards show how many people can play. Parkour starts with one, Capture and Ring need two.

| Template | How to win |
| --- | --- |
| **Parkour** | Run through the checkpoints in the shortest time. |
| **Capture** | Hold the hill until your team reaches the points target. |
| **Ring** | Push the other team out of the ring and win the most rounds. |
| **Ghost House** | Turn keys to light the manor and fight the ghosts, or hunt the haunted. See [how to play](ghost-house.md). |

## Use a map of your own

Ghost House can use a world you built or have permission to use. The other
templates build their own maps. You need permission to copy the whole map,
including protected regions, and to publish the game's copy.

1. [Add the world under Maps](maps.md). For an imported world, open it in
   [Build](building.md) and save it once so a game server can load it.
2. Open the branch in **Maps**. Under **Markers, spawns and regions**, select
   **Ghost House** in **Places for a game**. Pick a block and use **Add** in
   the checklist. Studio fills in the name and kind. For a key block, choose
   which side a player can stand on. Stage each edit, set **Maximum players
   on this map**, then choose **Review changes** and **Save revision**.
3. In **Games** → **New game**, choose **Ghost House** and **Next: name it**.
   Under **Which map?**, choose **One of my maps**. Select the branch you
   saved. Choose an incomplete map to see what it still needs.
4. Choose **Next: who plays**. Keep the player count within the map's
   limits. Choose **Make the game** and wait for the bot test.
5. [Open the game](#open-the-game) when the tests pass.

Atoll uses a separate copy of the saved version for each game. Later saves
leave the game and its running rounds alone. To take a newer version, open
**Rules**, select the updated map and choose **Save rules**. Test it
before opening the game. For a game that is already open, **Update for
players** can save, test and publish the change together. To switch back,
choose **Template map** instead. Opening an earlier game version also
restores the map it used. Discarding a draft restores the published choice.
If someone has edited the game’s copy or started a review on it, the next
update makes a fresh copy and leaves that work alone.

### Places for Ghost House

Number each group from 1 without gaps, for example `ghost_1`, `ghost_2`
and `ghost_3`. Use separate blocks in the Overworld, with X and Z between
−29,999,984 and 29,999,984 and Y between −64 and 319. Leave two clear
blocks above solid ground at every start and every standing marker beside
a key block. Put each key block one step north, south, east or west of
its marker, at foot or waist height. Use neutral starts and no teams.
The map needs at least as many player starts as its maximum player count.
Allow at least one key block for each [haunted player](ghost-house.md#settings).
For example, with 16 players and the default two ghosts, you need 14 key blocks.
With **When the house hunts** set to **Always**, all 16 need one.

The checklist shows which places are ready. When you make or save the game,
Atoll plans the bots’ walk on that exact map. If it names unreachable key
blocks, check the floor, doors and stairs on the way to their markers.
Save the repaired map and choose the new version in Studio.

| Name | Kind | Count | Where to put it |
| --- | --- | --- | --- |
| `haunted_N` | Spawn | 4–16 | Where the haunted can run and hide. |
| `ghost_N` | Spawn | 3–12 | Where ghosts and the house start, far from the haunted. |
| `lock_N` | Objective of kind `lock` and a marker with the same name | 12–32 pairs | Put the objective on a hidden key block and the marker where a player stands beside it. |
| `lamp_N` | Objective of kind `lamp` | 1–160 | A lamp that is off in the saved world. |
| `candle_N` | Objective of kind `candle` | 0–24 | A candle that can go out near a ghost. |
| `door_N` | Objective of kind `door` | 0–24 | A door that can slam shut. |
| `sound_outside_N`, `sound_upstairs_N`, `sound_cellar_N` | Marker | 0–8 each | Where noises come from outside, upstairs or in the cellar. |

For a custom lamp, its optional text field `on` names one lit block state
without spaces, such as `minecraft:sea_lantern`. The default is
`minecraft:redstone_lamp[lit=true]`.

A match can load up to 8 MiB, 256 region files and 4,096 saved chunks and files. With map
lighting, the stored overworld must fit in 24 by 24 chunks, including gaps.
If the map is too large, import just the playable part.

For `game.scaffold`, include `"map": {"map": "<map ID>", "branch": "main"}`.
You can add `revision` from `map.metadata` inside that object to check the
exact save. Omit `map` on later edits to keep that version. Send the branch
again to take its latest save, or send `"map": "template"` to switch back.

## Name it and test it

1. Choose **Next: name it**.
2. Enter a name, such as `Sky Steps`. Under **More options** you can set a
   **Game key**, the short name players can type after `/play`.
3. Choose **Next: who plays**.
4. Set **Players needed** to the minimum to start. For solo Parkour use 1.
5. Set **Places per round** to the most players you want in one round.
6. Press **Make the game**. Atoll prepares the game and its map, then bots
   play a test. Nobody can join it yet.

**It worked if the page says “Tests passed, ready to open”.**
If a check fails, find it in [the five checks](#the-five-levels) below.

<a id="let-players-in"></a>
## Open the game

1. Choose **Open to players**.
2. Check the address and the number of players per round.
3. Confirm with **Open to players**. Atoll publishes the game and opens its
   waiting room.
4. In the lobby, type `/play` and click your game.

**It worked if you enter the waiting room or the round starts right away.**
To change the countdown, open a previous release or check why the room
won't start, see [Let players in](open-a-game.md).

## Change the rules later

1. On the game's **Rules** tab, change a number or a kit. For
   Parkour, try increasing **Runs per player** from 2 to 3. If a value
   doesn't fit, the field explains why when you leave it.
2. Choose **Update for players** at the top of the page.
3. Check every change in the dialog. Publishing includes the whole draft,
   even entries that don't belong to the game.
4. Choose **Update**. Atoll saves your rules, tests them, publishes the
   version and starts it for new rounds.

Watch the version at the top of the game page. You can visit other pages
in Studio while you wait. Closing or reloading Studio stops the update
after its current step. Choose **Update for players** to continue. Atoll
can reuse a passing test for the same version.

## If an update stops

Players keep their previous version if a test or startup fails, someone
else changes the game, or you need approval or more permissions.

- If bots fail, correct the problem in **Rules**. Choose **Save rules**,
  then **Test with bots**. Changing a kit, rule, map or game code means you
  need a new passing test before you can publish.
- If someone else edited the game, check their changes before saving yours.
- If you need approval, the page tells you who can continue.

## Take single steps

Open **More actions** on the game to see which steps are available.

| Action | Result |
| --- | --- |
| **Rename** | Change **Game name**. Players see it when you open the new version. |
| **Test with bots** | Check the saved rules without opening them to players. |
| **Publish only** | Save a release. Players keep the earlier version until you open the new one. |
| **Try it yourself** | Start a development copy. A game with the key `hill` gets the server group `game-hill`. |
| **Open an earlier version** | Choose a previous publication for new rounds. |

## The five levels

| Check | What passing means |
| --- | --- |
| Definition | The game settings are valid and fit together. |
| Build | Atoll found the exact game code named by those settings. |
| Startup | A server started a round with that code. |
| Playability | Bots reached the goal. The other test ended with the named opponent winning, or with no winner if none was named. Replays agreed. |
| Release | All checks passed. You can submit the draft. |

A game that starts but can't be won passes Startup and fails Playability.
If the test hit a limit, the report names it.

Atoll deletes the test world afterwards. Tests give no rewards and save no
results. Development games made from templates record results under
`dev.<key>`. They never count towards released game records, even with the
same game name. No server pays out rewards.

<a id="give-players-something-to-do"></a>
<a id="give-a-game-a-service-secret"></a>
For custom code, see [player interactions](game-rules.md#give-players-something-to-do)
and [service secrets](game-rules.md#give-a-game-a-service-secret).

## Next

- [Let players in](open-a-game.md) covers the waiting room and launch commands.
- [Make a lobby menu](menu-actions.md) adds a button for your game.
- [Write your own rules in Rust](game-rules.md) shows how to replace a template's code.
