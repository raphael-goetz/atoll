# Give a kit or run an operation from a menu

Players can click a button to collect a kit, a set of items you choose.
Another button can run an approved task, such as starting a server.

**You need** [a menu](menu-actions.md) and an **Administrator** or **Owner**
account.

## Give a kit

1. Open **Content** → **New** → **Kit**.
2. Name the kit and choose **First item in it**. You can also let Studio
   make an item with the kit's name.
3. Choose **Create kit**. The first item goes in the hotbar.
4. Choose a slot to set its item and **Quantity**. Drag a stack or use
   Shift and an arrow key to move it. Choose an empty slot to add a stack.
   The armour slots and off hand each take one item made for that slot.
5. Under **Players can take it again after**, choose **At once**, a preset,
   or **Own time** for a wait of 1 to 3,600 seconds.
6. In your menu, choose the cell that should give the kit.
7. Under **When a player clicks it**, choose **Give a kit**.
8. Select the kit under **Which kit**.
9. [Publish the changes](publish-content.md#publish-it).
10. In Minecraft, make space in your inventory and click the button.

**It worked if you receive the items and a second click during the wait
tells you how long is left.**

Under **More options**, **Inventory size** sets how many ordinary slots
the kit can use, from 1 to 36. Move items out of the last slots before
you remove those slots. You can also choose which block the selected
item places in a game. **Items in this kit** links to the items themselves.

The layout gives preferred positions. If a slot is occupied when a player
takes the kit, the item goes in a free inventory slot instead.

> **Careful.** Without a cooldown, players can take the kit repeatedly.
> Each server tracks the wait separately and forgets it on restart.
> Keep one-time rewards out of kits.

## Plan a reward

**Use only currency for a reward that players can claim today.** With
`atoll up`, a published `give_reward` button pays each player once per
reward ID across the network. Editing the reward, adding another button or
restarting a server does not give the player another claim. Publishing a
reward by itself pays nobody.

The button needs a published binding. Studio can edit a reward but does
not yet offer this button in the menu picker. See the
[binding fields](../development/kraken-interactions.md#register-and-authorize-bindings).
The publisher must still have permission to publish and settle rewards
when the player clicks.

Keep the total at or below 10,000 units. The host refuses the entire
reward if it exceeds that limit or includes items, permissions or cosmetics.
The editor can save those grants for later use.

Open **Content** → **New** → **More kinds** → **Reward**. Give it a name
and choose **Create reward**. The first suggestion is one coin. Select
it to change the currency and amount or remove it to start over.

| Choose | What you can set |
| --- | --- |
| **Add item** | Choose an item and a quantity that fits in one stack. **More options** holds the block it places. |
| **Add currency** | Name the currency and enter 1 to 1,000,000 of its smallest unit. |
| **Add permission** | Name a player permission and choose how long it lasts, from one second to 365 days. It gives no staff access. |
| **Add cosmetic** | Name one cosmetic to unlock. |

Drag to reorder the list or use the up and down buttons. Keep between
1 and 64 things. For game names, Studio writes spaces as underscores
and uses lowercase letters. To check the exact names a game will read,
open **Technical details**. See the [example reward](../development/kraken-equipment.md#a-weekend-cup-reward).

## Approve an operation

An operation is a task Atoll can run for you. This example sets the number
of running copies of one server group to 1. Choose a test group first.
Setting a group to 1 can also reduce its size.

> **Careful.** Approval applies to every player and every matching menu,
> character, dialogue reply, hologram and piece of furniture in the network.
> You can't limit approval to particular players.

1. In **Settings** → **Developer console**, select `menu.actions.approve`.
2. Use the [approval example](../architecture/hud-menu-runtime.md#operations)
   for `group.scale`. Fix `group_id` to your chosen server and bind
   `network_id` to the current network. To allow only one copy, set both
   limits for `replicas` to 1.
3. Choose **Review change**.
4. Confirm with **Apply menu.actions.approve** after checking the limits.
5. Choose the cell, then **Run a task on the network** under
   **When a player clicks it**.
6. Search for `group.scale` under **Which task** and choose the matching task.
7. Under **Say more about it**, choose **Replicas** and enter 1.
8. Publish the menu and try the button.

**It worked if the group under Servers runs one copy.** Check
`menu.actions.list` to see the approval. Use `menu.actions.revoke` to stop
future clicks.

Approval needs `network.write` and the task's own permission. Only certain
tasks using `network.scale` or `instance.console` qualify. Free console
commands and tasks requiring confirmation are excluded. By default a
player waits 5 seconds between runs. The network allows 30 runs per
minute per approval, or 10 for console operations. Both limits can change.

## If something does not work

| The player sees | Do this |
| --- | --- |
| `This action is not enabled on this network.` | [Approve the operation](#approve-an-operation), or allow the value that the button asks for. In a live environment, a button cannot run an operation that staff must confirm. |
| `Please wait a moment before you do that again.` | Wait. One player did this too often. |
| `Too many players are doing this right now.` | Allow more runs per minute in the approval. |
| `That did not work.` | Read the log in the terminal where you started Atoll. It names the operation. |
| `This kit needs the server resource pack.` | The player has to accept the resource pack. |
| `You can get this kit again in … seconds.` | Wait, or change **Players can take it again after** in the kit. |
| `There is not enough room in your inventory for this kit.` | The player has to make room. |

## Next

- [Make a lobby menu](menu-actions.md) connects the buttons to a hologram.
- [Publish an item](publish-content.md) adds an icon or a kit item.
