# Make a lobby menu that sends players to games

At the end, players open a menu in the lobby and choose a game. The menu can
also show how many players are online, start a server and give a kit.

You need the role **Administrator** in the network, and a game that is
[open to players](make-a-game.md#let-players-in).

## Set it up

### Name the destination

1. In Studio, open **Content**. If the page offers **Install built-in types**,
   choose it.
2. Choose **New**, then the kind for network settings.
3. Add a route. Give it a name, such as `arcade`, and choose the server group of
   the game. `game.get` shows it as `live.group_id`. The group of the game
   `hill` is called `play-hill`.

### Make the menu

1. Create an item for each icon, and one item that opens the menu.
2. Choose **New**, then the menu.
3. Under **Opened by**, choose the item that opens it.
4. Add a slot for each thing a player can do:

   | The player | Set in the slot |
   | --- | --- |
   | sees who is online | The label `<online:int> online` and no action |
   | goes to a game | The action `transfer`, your network settings and the route `arcade` |
   | gets a kit | The action `give_kit` and the kit |
   | starts a server | The action `run_operation` with `group.scale` and `{"replicas": 1}`. [Approve it](#approve-an-operation) first. |

5. Choose **Publish**, look at the changes and publish them. The lobby restarts
   with the new menu.

The same actions work on an [NPC, in its dialogue and on a
hologram](../development/kraken-interactions.md#npc).

A kit has a waiting time of up to one hour. It starts again when the server
restarts, so do not use a kit for something a player may get only once.

## Join a waiting room

If the game has a waiting room, the player joins the line. They see their
position and the countdown. Every member of a party has to join. A player who
does not want to wait types `/cancel`.

After the round, players return to the lobby and can choose again.

Keep the waiting room that Atoll made for the game. If you remove it, the button
stops working.

## Approve an operation

A button that runs an operation does nothing until you approve the operation.

**The approval holds for every player who can open the menu.** You cannot limit
it to some players yet.

1. In Studio, open **Settings**, **Developer console**, then
   `menu.actions.approve`.
2. Enter the operation and the values. Fix every value that a player must not
   choose. [Operations](../architecture/hud-menu-runtime.md#operations) has an
   example.
3. Choose **Review change** and confirm.

One player waits 5 seconds between two runs, and all players together can run it
30 times a minute. You can change both numbers.

`menu.actions.list` shows what is approved. `menu.actions.revoke` takes it back
at once.

## If something does not work

| The player sees | Do this |
| --- | --- |
| A dash instead of a number | Wait a few seconds after the server started. The rank is always a dash: Atoll has no ranks yet. |
| `This action is not enabled on this network.` | [Approve the operation](#approve-an-operation), or allow the value that the button asks for. |
| `This destination is not available right now.` | Check that the game has a running server and belongs to the same environment as the lobby. |
| `There is no free place right now.` | Start more servers for the game. |
| `The game queue is full or locked. Returning to a lobby.` | Try again when the next round opens. |
| `The arena could not start this round. Returning to a lobby.` | Read `failures` in `queue.inspect`. |
| `Your place in the game queue expired. Returning to a lobby.` | Choose the game again. |
| `Please wait a moment before you do that again.` | Wait. One player did this too often. |
| `Too many players are doing this right now.` | Allow more runs per minute in the approval. |
| `That did not work.` | Read the log of `atoll up`. It names the operation. |
| `You are not allowed to do that.` | A server module refused it. |
| `This kit needs the server resource pack.` | The player has to accept the resource pack. |
