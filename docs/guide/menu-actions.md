# Make a lobby menu

Players will click floating text in your lobby, then choose an item in a
menu to join a game. This example calls the route to that game `arcade`.

**You need** an **Administrator** or **Owner** account, a
[game open to players](open-a-game.md) and [an item](publish-content.md)
for the menu icon. Work in the same content environment as the lobby.

## Set it up

A route is a name for a destination. It points to the whole group of
servers that run your game, so it still works after a server restarts.

1. Open **Account** using your initial in Studio.
2. Turn on **Show technical details**.
3. Under **Servers**, open the game's player server, such as `play-hill`.
4. Copy **Server ID** under **Technical details**. It starts with `grp_`.
5. Open **Content**. If offered, choose **Install built-in types**.

### Name the destination

1. Open your existing network setting. If you have none, choose **New** →
   **More kinds** → **Network setting** and name it.
2. Under **Routes**, enter `arcade` in **Name of a new one**.
3. Choose **Add**.
4. Paste the **Server ID** into the new field. Keep any existing routes.
5. Wait for the entry to save. If you need its **Content ID**, you'll find
   it under **Technical details**. It starts with `cnt_`.

### Make the menu

1. Choose **New** → **Menu**.
2. Enter a name, such as `Games`.
3. Choose your icon under **First item in it**.
4. Choose **Create menu**.
5. In the first page, set **Title** and **Rows**. Each row has nine places.
   Keep the default three rows for this example.
6. In **Slots**, open the first slot. Keep its **Index** to put the icon
   in the middle. Studio counts from 1, so 10 starts the second row.
7. Enter the game's name under **Label**. Fill in the language text and
   **Packaged**, the text for players without a matching language.
8. Open **More options** in the slot and choose **Add action**.
9. Set **Kind** to **Transfer**.
10. Choose your network setting in **Network**.
11. Enter `arcade` in **Route**. Wait for the changes to save.

Use **Add slot** for another button. Give it a different **Index** and
select an **Item**. Leave the action empty for a label that only shows
information, such as `<online:int> online`.

### Put it into the lobby

1. Stand where you want the text in Minecraft. Press F3 and note the three
   numbers after `XYZ`.
2. In Studio, choose **Content** → **New** → **Hologram**.
3. Enter a name and choose **Create hologram**.
4. Set **Line 1** to `Click to play`.
5. Choose **Choose a place** and select the lobby under **Place**.
6. Enter **X**, **Y** and **Z**. Add 2 to Y to put the text above your feet.
7. Under **When a player clicks it**, choose **Open a menu**.
8. Under **Which menu**, select **Games** or the name you gave your menu.
9. [Publish the changes](publish-content.md#publish-it). Check the destination
   in the review and wait for the lobby to load the new version.
10. In Minecraft, click the floating text, then the item.

**It worked if the menu opens and the item takes you to the right game.**
A later update to just the menu closes open menus and takes effect without a
lobby restart.

## Other ways to open the menu

You can also use [a character](../development/kraken-interactions.md#npc).
To use an item, look under **More options** in the menu for **Opened by**.
Players need the item in their inventory. The lobby doesn't hand it out.
Try **Give it to me in the game** on the item's page. A new lobby starts
with empty inventories.

## Join a waiting room

If the game has a waiting room, the player joins the line. They see their
position and the countdown. Every member of a party has to join. A player who
does not want to wait types `/cancel`. After the round, players return to the
lobby.

Keep the waiting room that Atoll made for the game. If you remove it or switch
off matchmaking, the button stops working.

## If something does not work

| The player sees | Do this |
| --- | --- |
| A dash instead of a number | Wait a few seconds after the server started. The rank placeholder always shows a dash. |
| `This destination is not available right now.` | Check that the game has a running server and belongs to the same environment as the lobby. |
| `There is no free place right now.` | Start more servers for the game. |
| `The game queue is full or locked. Returning to a lobby.` | Try again when the next round opens. |
| `The arena could not start this round. Returning to a lobby.` | Read `failures` in `queue.inspect`. |
| `Your place in the game queue expired. Returning to a lobby.` | Choose the game again. |
| `You are not allowed to do that.` | A server module refused it. |

## Next

- [Give a kit or run an operation](menu-buttons.md) adds other actions and explains their error messages.
- [Lead players to your games](lobby.md) shows how players can also join with `/play`.
