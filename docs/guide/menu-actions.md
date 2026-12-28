# Menus that reach the whole network

A menu can show how many players are online, move a player to another group,
start an operation and hand out a kit. An account with the role
`admin` can do all of the following. The role `developer` can write the
entries and approve operations, but not install schemas or publish. How it
works inside is described in [HUD and menu runtime](../architecture/hud-menu-runtime.md#actions).

## Set it up

1. In Studio, open the content explorer of Kraken CMS and install the pack
   schemas, the menu, NPC and hologram schemas, and the game, kit and network
   schemas.
2. Create a network settings entry. Its `routes` give each destination a
   name, for example `{"routes": {"arcade": "grp_…"}}`. For a game,
   [open it to players](make-a-game.md#let-players-in) and use the
   `group_id` from `game.launch`, also shown as `live.group_id` in `game.get`.
   The group must exist by the time you request review.
3. Create an item for the icons and, if you want one, a kit that contains it.
   Set `cooldown_seconds` in the kit, up to one hour, to make players wait
   between two kits. The time starts again when the server restarts and does
   not follow a player to another server. Do not use it for something a player
   may get only once. That will be the action `give_reward`, which is refused
   today.
4. Create the menu. These are typical slots:

   | Slot | Setting |
   | --- | --- |
   | Players online | Label `<online:int> online`, no action |
   | Go to the arcade | Action `transfer` with the network settings entry and the route `arcade` |
   | Start a server | Action `run_operation` with `group.scale` and `{"replicas": 1}` |
   | Starter kit | Action `give_kit` with the kit |

5. Publish the draft. New or changed network settings start a new lobby and
   move its players there. Later changes to menus, items and kits arrive
   while people stay where they are. The plan names the kind and environment
   of the group behind each route.

The same actions work on an [NPC, a reply in its dialogue or a
hologram](../development/kraken-interactions.md#npc). The approvals and limits
below hold for all of them together.

## Join a waiting room

With `atoll up`, a `transfer` to a game with a waiting room puts the player
in the same line as players who use the room's address. The proxy shows their
position and the countdown in limbo. Each party member must join the same
room, using either the menu or the address. The group can start a server
on demand.

Players who clicked can type `/cancel` until the game confirms their seat.
If the connection drops while they wait, reconnect at the lobby address
within the queue's grace period to keep the place. After cancellation or a
finished round, players return to a lobby and can click again. If no lobby
has room, they wait in limbo for a lobby. Games can still start while the
lobby is full. A player ready to enter a lobby has priority for the last
shared network place.

For a published arena game, keep the managed room created by `game.launch`.
Removing it or switching off matchmaking closes the menu route. If Kraken
withdraws the game's release, players who joined through a menu and are
still waiting return to a lobby. Launch an available release to reopen the route.

Transfers stay within the same environment and cannot lead to a `build` or
`dev` group. A proxy without a connection to the control plane cannot take
menu moves.

The values `rank` and `queue_position` usually show a dash. Ranks have no
source yet. Players see their place in limbo after the lobby menu closes.

## Approve an operation

A menu can only name an operation that exists and changes something. It does
nothing until it is approved. The built-in roles `developer` and `admin` can
approve, if they also hold the operation's own grant. A person has to confirm
it.

**The approval holds for every player who can open the menu, click the NPC or
hologram, or use a piece of furniture that names the operation.** You cannot
limit it to some players until Atoll has ranks that can set permission nodes.

Run `menu.actions.approve` and confirm it, for example with the input shown
under [Operations](../architecture/hud-menu-runtime.md#operations). Fix every value
that players must not choose. `player_wait_seconds` is how long one player
waits between two runs (normally 5), and `runs_per_minute` is how often all
players together may run it (normally 30). `menu.actions.list` shows what is
approved, `menu.actions.revoke` takes it back at once.

For operations with the grant `instance.console`, such as `menu.open`,
`runs_per_minute` is normally 10. A server accepts 30 console commands a
minute from everybody together, so staff keep two thirds of them. You can set
another number. Each approval counts on its own: three such approvals on one
server can use up the whole allowance.

Every run is in the audit log under the actor `menu-actions:<network ID>`,
with the menu slot, its action and the release. It does not say which player
clicked, because audit rows stay when a player's data is erased.

## If something does not work

| You see | Reason |
| --- | --- |
| A dash instead of a number | The server has no current values. They come a few seconds after it starts. |
| This action is not enabled on this network. | The operation is not approved, the menu asks for a value outside the approved limits, or the change needs a confirmation by staff. |
| This destination is not available right now. | The group has no ready server, does not exist, is a `build` or `dev` group, or belongs to another environment. |
| There is no free place right now. | All servers of the group are full. |
| The game queue is full or locked. Returning to a lobby. | The line has reached its limit or a round is about to start. Try again after the room opens. |
| The arena could not start this round. Returning to a lobby. | Inspect `failures` in `queue.inspect` for the cause. |
| Your place in the game queue expired. Returning to a lobby. | The proxy lost the reservation. Click again to take a new place. |
| Please wait a moment before you do that again. | The player's own waiting time for this operation has not ended. |
| Too many players are doing this right now. | All players together reached the approval's runs per minute. |
| That did not work. | The operation failed or took longer than three seconds. The log of the control plane names it. |
| You are not allowed to do that. | A server module denied the player the action's permission node. Atoll has no operation for this yet. |
| This kit needs the server resource pack. | An item of the kit has its own model and the player declined the pack. |
