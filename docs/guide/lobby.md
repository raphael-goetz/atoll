# Open the Ghost House gate

Give players a night road to the manor when they join the proxy. The
caretaker sends them to your game's waiting room. The five gravestones
teach the rules to anyone who comes within four blocks.

## Make the forecourt

1. [Make, test and publish Ghost House](ghost-house.md#start-a-game).
   Build and publish its Java pack. Open the game with
   [`game.launch`](make-a-game.md) and wait for its rollout to finish.
   The example below uses the game key `manor`.
2. Use the same network and a staff session. Its selected lobby must be
   read-only and follow the Kraken environment `dev`, as it does with
   `atoll up`. Leave a port and enough memory for a replacement lobby.
   If necessary, launch the game with `"replicas":0` to start the arena
   on demand.
3. Review the plan and apply it.

   ```sh
   atoll ops call lobby.scaffold --review --scope '{"network":"<id>"}' \
     --input '{"template":"ghost-house","key":"manor"}'
   ```

   Check the destination, the live game's seed, the map and any entries to
   replace. If the plan says `on_trial: true`, Kraken is still testing that
   release. You cannot scaffold a lobby for a withdrawn release. Applying
   approves the map with its baked light and opens a Kraken draft. Save the
   returned `lobby` and `previous_revision`. Players still see the current lobby.

4. In Kraken, open the returned `draft_id`. Translate the caretaker and signs
   in their `translations` fields. Keep the route in the settings, gate and
   caretaker together. [Request review and publish](publish-content.md)
   with the latest `edit_version`. The lobby follows the release and restarts
   with the map. Check `group.get` for rollout progress.

## Visit and restore

Join the proxy at its usual address and accept the pack. The first visit
starts a seven-second flight to the lit window. Sneak to end it early.
The window goes dark every minute or two, then a figure looks out.
The shutter covers the glass while the surrounding light stays baked.
Use `/pictures off` to skip [automatic scenes](publish-content.md#start-a-scene-automatically)
on this server.

Right-click the caretaker. Choose **Open the gate** to join the waiting
room. With two or more players, you have eight seconds to
[choose a side](ghost-house.md#haunt-or-be-haunted) or leave it to the draw.
Solo players and groups facing only the house skip this choice. The sign
counts players in the game group. A dash means the count is unavailable.
After the round, you return to the road.

If Kraken withdraws the game release, the gate closes. Players who used
the gate and are still in the waiting room return to a lobby. Rounds in
progress can finish.
Use `game.launch` with an available release to reopen the same gate.

To undo a proposal, discard its draft. To bring back the former lobby
after publication, [roll the group back](publish-content.md#roll-back)
to `previous_revision` with `group.rollout.begin`. A rollback to a
different release stops following. Use `group.content.set` to follow
`dev` again. To change the destination or match a new house seed, run
`lobby.scaffold` again after launching the game. Review any translations
that the new draft would replace.
