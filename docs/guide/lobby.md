# Lead players to your games

Players can find a game from the lobby and return after a round. Atoll
adds each open game to `/play` automatically.

**You need** [a game open to players](open-a-game.md) on the same network.

1. Join the lobby in Minecraft.
2. Type `/play`.
3. Click the game's name.
4. Type `/lobby` to return. If you're in a round, confirm that you want to leave.

**It worked if the game takes you to its waiting room or straight into a
round.** If the game is missing, check that you opened the published
version and that the lobby and game run in the same environment.

## What players can type

These commands work in every lobby and in every game on the network.

| A player types | What happens |
|---|---|
| `/play` | Lists up to ten open games, the fullest first. A click on a name joins |
| `/play sky-steps` | Joins the waiting room, as the game's own address does. The full name works too if no other open game has it |
| `/lobby` or `/hub` | Takes the player back to the lobby. While they wait for a game, it ends the wait, as `/cancel` does |

The Tab key completes the commands and the short names of the games.

A player in a round is asked once before `/lobby` takes them out of it.
`/play` with a game's name does not leave a round. It shows a link to the
lobby instead. The player can join another game when the round they left has
ended. If they try earlier, the lobby names the open games once it is over.

`/lobby` picks the lobby in the same way as at the end of a round. If no lobby
can take the player, they stay where they are and read why. Both commands move
only the player who typed them. The rest of their party stays, and each member
who wants to play joins with their own `/play`.

`/play` names only games that are open to that player: a closed game, one in
another environment and one they are banned from are missing. It lists the games
opened with [`game.launch`](open-a-game.md#let-players-in) or in Studio, not
other waiting rooms. A new name of a game reaches players when you open that
version. Staff who are hidden or watch a player are not counted.

Players also read one line when they reach a lobby after joining, such as
`Open games: [Ghost House] [Sky Steps]`. They read it once in a visit. A lobby
stays silent if its content has a route to a game, as the road below does.

### Turn the commands or the line off

1. In Studio, open **Servers** and choose your lobby.
2. Open **Settings**.
3. Change one of the switches below.
4. Check the effect on the whole network before you confirm.

- **Players can use /play and /lobby**. While this is on, the proxy answers
  `/play`, `/lobby` and `/hub` itself, and commands with these names on your
  servers are never reached. Turn it off to give all three back to your
  servers. This also turns off the line in the lobby.
- **Name the open games in the lobby**. Turn it off to keep the lobby silent.
  The commands keep working.

> **Careful.** `queue.settings.set` replaces the whole policy. Leaving out a
> waiting room closes it.

From the terminal, read `queue.settings.get` first. Change `player_commands`
or `announce_games`, then send the entire policy back with the revision
you read as `expected_revision`.

A running proxy follows within seconds. The list behind the Tab key changes
when a player next changes servers. A proxy of your own needs the connection to
the control plane. Without it, these commands go to your servers.

## Open the Ghost House gate

This optional [Ghost House](ghost-house.md) lobby adds a night road to the
template manor. It uses the published game’s seed, even when you play on
a map of your own. Three lines above the gate tell arriving players how to
join, turn a key and fight back. Walk within four blocks of a gravestone
to read its epitaph.

### Make the forecourt

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

1. [Make, test and publish Ghost House](ghost-house.md#start-a-game).
   Build and publish its Java pack. Open the game with
   [`game.launch`](open-a-game.md) and wait for its rollout to finish.
   The example below uses the game key `manor`.
2. Use the same network and a staff session. Its selected lobby must be
   read-only and follow a Kraken environment (`dev` for the default lobby).
   Leave a port and enough memory for a replacement lobby.
   If necessary, launch the game with `"replicas":0` to start the arena
   on demand.
3. Review the plan and apply it.

   ```sh
   atoll ops call lobby.scaffold --review --scope '{"network":"<id>"}' \
     --input '{"template":"ghost-house","key":"manor"}'
   ```

   Check the destination, the game's seed and the map. Under `groups`, check
   which Kraken environment each lobby on this template follows.
   Save each group ID and its `previous_revision` for rollback. If the plan says
   `on_trial: true`, Kraken is still testing the game release. You cannot
   scaffold a lobby for a withdrawn release.

   Applying publishes the map with its baked light and opens a separate
   Kraken draft. The same network reuses an existing map release for the
   same world and validation profile. Save the returned `map` and `draft_id`.
   Players still see the current lobby.

4. In Kraken, open the returned `draft_id`. Translate the caretaker and signs
   in their `translations` fields. Keep the route in the settings, gate and
   caretaker together. You can add other routes.
   [Request review and publish](publish-content.md) with the latest
   `edit_version`. Each approved lobby gets the map and gate when the release
   reaches its environment, including after promotion to `production`.
   Check `group.get` for rollout progress.

### Visit the forecourt

Join the proxy at its usual address and accept the pack. The first visit
starts a seven-second flight to the lit window. Sneak to end it early.
The window goes dark every minute or two, then a figure looks out.
The shutter covers the glass while the surrounding light stays baked.
Use `/pictures off` to skip [automatic scenes](publish-scene.md)
on this server.

Right-click the caretaker by the gate. Choose **Open the gate** to join the
waiting room or ask a question first. From any answer, choose **Back** for
another question or **Open the gate** to play. After the draw, right-click
one of four [kits](ghost-house.md#kits).
If you play alone, the house hunts you. The sign
counts players in the game group. A dash means the count is unavailable.
After the round, you return to the road.

If Kraken withdraws the game release, the gate closes. Players who used
the gate and are still in the waiting room return to a lobby. Rounds in
progress can finish.
Use `game.launch` with an available release to reopen the same gate.

### Change the lobby

Later content releases keep the map and its arrival points. Players stay
where they are when only games, menus, texts or items change. Some changes
still [need a new
lobby](../architecture/content-delivery.md#which-changes-are-live), for
example another map, a new block or a scene. If a release doesn't fit the
map, the lobby keeps its working release. Check `content.blocked` in
`group.get` for the reason. After correcting the problem, publish a new
release or call `group.content.set` to retry.

For a new destination or house seed, launch the game and run
`lobby.scaffold` again. Also run it to approve a new lobby group. It reuses
your editable draft or opens a new one after publication or discard. It
adds missing entries, updates unchanged gate and map references, and keeps
your edits. Check `differences` in the plan, especially if you changed the
gate route or the caretaker's dialogue.
If the content is already published and only the group list changed,
retry the release with `group.content.set` after approving the groups.

To update an older lobby, run `lobby.scaffold` again and publish the draft.
It adds the instructions and puts buttons on the original Ghost House
answers if the dialogue still matches the previous template. If you edited
the dialogue, add the buttons you want in the draft before publishing.

### Use the lobby's map in quests

Some blocks ask where something happens, such as the place that a quest
sends a player to. Your lobby counts as well.

1. Open **Maps** and choose the lobby's map.
2. Choose **Add to Content**. This takes the newest published version.
3. Choose the map in the place that asks for it, then
   [publish the changes together](publish-content.md#publish-it).

A place counts only while the lobby runs that version. Repeat step 2 and
publish whenever the lobby gets a new version of its map. The map of a game
is there already, because opening the game adds it.

### Restore a lobby or archive a map

After publication, [roll each affected group back](content-versions.md)
to its saved `previous_revision` with `group.rollout.begin`. This restores
its former map. A rollback to a different release stops following. Use
`group.content.set` to follow the group's original Kraken environment again.

Before publication, use `kraken.draft.discard` with `draft_id` and the
current `edit_version` as `expected`. **Discarding the draft leaves the
published map in the catalog.** To remove an unused map from the usual
listing, archive it.

```sh
atoll ops call map.archive --review --scope '{"network":"<id>"}' \
  --input '{"map":"<map>","archived":true}'
```

Archiving keeps all releases. Atoll has no permanent map deletion command.
Find archived maps with `map.list` and `{"include_archived":true}`. To
scaffold the same map again, first restore it with `map.archive` and
`"archived":false`.

## Next

- [Make a lobby menu](menu-actions.md) lets players click a sign to choose a game.
- [Let players in](open-a-game.md) explains the room limits and countdown.
