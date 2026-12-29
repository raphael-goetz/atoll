# Publish an item

You'll make an item in Studio, publish it to the lobby and put it in
your Minecraft inventory. Try a compass called `Trail Finder`.

**You need** an **Administrator** or **Owner** account to publish.
A **Developer** can prepare a draft. These steps use **Development**
(`dev`), the content the default lobby follows.

## Make the item

1. Open **Content** in Studio. If offered, choose **Install built-in types**.
2. Choose **New** → **Item**.
3. Enter `Trail Finder` in **Name**.
4. Choose **Create item**.
5. Choose a **Base item** such as a compass. It supplies the normal
   Minecraft behaviour.
6. For your own artwork choose **Use a picture** or **Use a model (.bbmodel or .json)**.
   See [Upload models, textures and sounds](assets.md).
7. Choose **Add…** → **Description** to add a line players can read.
8. Wait for **Saved**. Only people working on the draft can see your changes.

If you choose **Leave and keep them**, reopen the same draft in this
browser. Tabs share one unsaved copy per account, network, environment
and entry. Finish editing an entry in one tab before changing it in another.

> **Careful.** Avoid a bundle as the base item. Items players store in it
> can be lost.

## Publish it

1. Choose **Publish 1 change**. The number changes with the size of the draft.
2. Check **What changed** and **What players will see**. Publication
   includes every change in this draft. If a check fails, correct the
   entry or file it names.
3. If you see **Request review**, choose it. Ask another reviewer to open
   the same page and choose **Approve**. If the button says **Submit changes**,
   submit the draft for someone with permission to publish.
4. Choose **Review and publish** when it's available.
5. Confirm the destination, for example **Publish to Development**.

The default lobby loads new content automatically. The first publication
replaces the lobby. Later item changes usually arrive while people play.
A new block requires a new server. See [what players see during an update](../architecture/content-delivery.md#what-players-see-during-a-live-update).

<a id="hand-it-to-a-player"></a>
## Give it to yourself

1. Join the lobby in Minecraft and accept the resource pack.
2. In Studio, open the item under **Content**.
3. Choose **Give it to me in the game**.
4. Check **Server**. If there's a choice, select the one you're playing on.
5. Fill in **Player name or UUID**. Name lookup needs **Owner** or the
   **Identity reviewer** duty alongside your item permissions. A UUID is a
   player's unique account ID. Someone with identity access can copy
   **Player UUID** from **Technical details** on the player's page.
6. Set **Amount** to 1.
7. Choose **Give to player**.

**It worked if Trail Finder appears in your inventory.** If the connection
drops, check your inventory before trying again. A second request can give
you another stack. A replacement lobby starts with an empty inventory.

## If it does not reach the servers

| You see | Do this |
|---|---|
| **No server follows your content yet** | Choose a server to receive updates, then publish again. |
| **… cannot load this version** | Read the reason beside it. Correct the item and publish again. |
| **All available game ports are in use** or **full** on **Servers** | [Make room for one more server](machine-limits.md). |

[Failure and recovery](../architecture/content-delivery.md#failure-and-recovery)
explains the other reasons.

## Who has to approve

By default, a person's changes in Development and staging need no other
reviewer. Live changes need another person's approval. Drafts made by a
program or AI client need human approval everywhere. Publishing to a live
environment or retiring content also needs **Owner** confirmation.

To check the rules, open **Content** → **More actions** → **Versions** →
**Change review policy**.

## Other kinds of content

- Choose **New** → **Block**, give it a name and choose a square PNG or a
  Java model. A picture covers all six sides. Studio makes the item that
  places the block and sets the block to drop that item when broken.
  Choose **Another item** or **Nothing** to change the drop. **More options**
  holds the placing item and sounds. Set **Players walk through it** before
  publishing. It changes the underlying game block, which has to stay the
  same after publication. The server saves **Breaks like** and **Light** but
  still uses the game block's mining speed and light. See the
  [block runtime limits](../architecture/block-runtime.md#known-limits).
- **Furniture** starts under **New** → **More kinds**. Choose a Blockbench or
  Java model. Keep **Make the item for it** to save both together, or pick an
  item that places no other furniture. Choose how it turns and what happens
  when a player uses it.

  Open **Seats and boxes**, then choose a seat or a box to edit its position
  in blocks. Green marks seats, amber marks solid boxes and blue marks
  clickable boxes. Keep at least one box so players can remove the piece.
  **More options** lets you move the model separately or require a permission
  to place it. Players can place furniture only where they may build.
  Remove placed pieces before removing their definition or they stay as
  invisible blocks. See [Placed furniture](../architecture/furniture.md).
- **Sound in a place** can use a recording or a game sound. See
  [Play a sound in a place](assets.md#play-a-sound-in-a-place).
- **Menus** have [a page of their own](menu-actions.md).

## More content tasks

- <a id="publish-a-custom-item"></a>[Publish an item](#make-the-item)
- <a id="publish-a-custom-mob"></a>[Publish a mob](publish-creature.md)
- <a id="publish-a-scene"></a><a id="start-a-scene-automatically"></a><a
  id="play-or-stop-a-scene"></a>[Publish a scene](publish-scene.md)
- <a id="what-players-see-during-a-live-update"></a>[What players see during a
  live
  update](../architecture/content-delivery.md#what-players-see-during-a-live-update)
- <a id="name-and-picture-in-the-server-list"></a>[Name and picture in the
  server list](server-list.md)
- <a id="roll-back"></a><a id="pin-or-follow"></a>[Go back to an earlier
  version](content-versions.md)
- <a id="more-servers-on-one-machine"></a>[Run more servers on one
  machine](machine-limits.md)
- <a id="find-the-players-uuid"></a>[Give items and find a UUID from a
  program](../api/README.md#give-items-and-open-menus)

## Next

- [Upload artwork](assets.md) gives your item its own look.
- [Make a menu](menu-actions.md) uses your item as a button.
- [Go back to an earlier version](content-versions.md) restores an item after an unwanted change.
