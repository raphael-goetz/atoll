# Publish an item

At the end, your own item is on your servers and in your hand. You need the role
**Administrator** or **Owner**. A **Developer** can prepare everything, but not
publish it.

## Make the item

1. In Studio, open **Content**. If the page offers **Install built-in types**,
   choose it.
2. Choose **New**, then the kind **Item**. Enter a name and choose **Create
   item**.
3. Choose **Use a picture** or **Use a model (.bbmodel or .json)**. See
   [Upload models, textures and sounds](assets.md).
4. Change the name, the description and what the item does. **Add…** has more
   settings. The item saves itself.

Do not use a bundle as the base item: what players put into it is lost.

## Publish it

Players see nothing before this.

1. Choose **Publish 1 change**. The page shows **What changed** and **What
   players will see**, and checks the changes. If a check fails, it names the
   entry and the file.
2. If the page says **Request review**, choose it. Another person then opens the
   same page and chooses **Approve**.
3. Choose **Review and publish** and confirm.

The lobby of `atoll up` takes the new version by itself. Your first version
restarts it. Later ones usually do not, and players load the new resource pack
while they play. A new block needs a new server: players move to another lobby.
[What players
see](../architecture/content-delivery.md#what-players-see-during-a-live-update)
has every case.

### Who has to approve

| Environment | A change by a person needs |
|---|---|
| Development and `staging` | No approval |
| Live | The approval of somebody else |

A change made by a program or an AI client needs the approval of a person in
every environment. To change the rules, open **Content**, **More actions**,
**Versions**, then **Change review policy**.

<a id="hand-it-to-a-player"></a>
## Give it to yourself

1. Join your network with Minecraft.
2. Open the item in **Content**. Under the preview you find **Give it to me in
   the game**.
3. Choose the server and enter your name or UUID and the amount. Only an
   **Owner** can use the name. Everybody else needs the UUID. The **Owner**
   finds it on the page of the player, under **Technical details**.
4. Choose **Give to player**.

The item goes into your first empty slot. When the lobby is replaced, everybody
starts with an empty inventory, and the item is gone.

## If it does not reach the servers

| You see | Do this |
|---|---|
| **No server follows your content yet** | Choose a server to receive updates, then publish again. |
| **… cannot load this version** | Read the reason beside it. Correct the item and publish again. |
| **All available game ports are in use** or **full** on **Servers** | [Make room for one more server](machine-limits.md). |

[Failure and recovery](../architecture/content-delivery.md#failure-and-recovery)
explains the other reasons.

## Other kinds of content

- **Furniture** needs an item that places it: make both and name the item in the
  furniture. Players can place it only where the world can be changed, not in
  the lobby. Before you remove a kind, remove the placed pieces, or they stay as
  invisible blocks. See [Placed furniture](../architecture/furniture.md).
- **Sounds** need a sound and a sound placement. See
  [Sounds](../development/sounds.md).
- **Menus** have [a page of their own](menu-actions.md).

## Other pages

These parts have moved.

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
