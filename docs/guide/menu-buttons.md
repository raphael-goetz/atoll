# Give a kit or run an operation from a menu

At the end, a button in your menu gives players items or does something in your
network, such as starting a server. You need the role **Administrator** in the
network and a [menu](menu-actions.md).

## Give a kit

1. Choose **New**, then **Kit**, and add an entry for each stack.
2. Give each entry an **Id** of its own: `kitentry_` and 26 characters, as in
   this [example](../development/kraken-equipment.md#a-two-team-arena-kit).
3. To make players wait between two kits, set **Cooldown seconds**, up to 3600.
   **Without it they can take the kit again and again.**

Every server counts for itself and starts again after a restart. So do not use a
kit for something a player may get only once.

## Approve an operation

A button that runs an operation does nothing until you approve the operation.

**The approval holds for every player, and for every menu, NPC, hologram and
piece of furniture in this network that names the operation.** You cannot limit
it to some players yet.

1. In Studio, open **Settings**, **Developer console**, then
   `menu.actions.approve`.
2. Enter the operation and the values. Fix every value that a player must not
   choose. [Operations](../architecture/hud-menu-runtime.md#operations) has an
   example, and says which operations are possible.
3. Choose **Review change** and confirm.

One player waits 5 seconds between two runs, and all players together can run it
30 times a minute. You can change both numbers. `menu.actions.list` shows what
is approved. `menu.actions.revoke` takes it back at once.

## If something does not work

| The player sees | Do this |
| --- | --- |
| `This action is not enabled on this network.` | [Approve the operation](#approve-an-operation), or allow the value that the button asks for. In a live environment, a button cannot run an operation that staff must confirm. |
| `Please wait a moment before you do that again.` | Wait. One player did this too often. |
| `Too many players are doing this right now.` | Allow more runs per minute in the approval. |
| `That did not work.` | Read the log of `atoll up`. It names the operation. |
| `This kit needs the server resource pack.` | The player has to accept the resource pack. |
| `You can get this kit again in … seconds.` | Wait, or change **Cooldown seconds** in the kit. |
| `There is not enough room in your inventory for this kit.` | The player has to make room. |
