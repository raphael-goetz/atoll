# Make a lobby menu

Players click floating text in your lobby, then choose a game from a chest.

**You need** an **Administrator** or **Owner** account and a
[game open to players](open-a-game.md). Work in the same content
environment as the lobby.

## Start with the open games

With at least two games open to players in the lobby's environment, open
**Content** → **New** → **Menu**. Name the menu, choose **Your open games**
and choose **Create menu**. If Menu is missing, install the built-in types
under **Content** → **More actions** → **Own types** first.

Studio adds a button for each open game and an item called **Game compass**
that opens the menu. Check the names and pictures, then
[publish the changes together](publish-content.md#publish-it).
[Give the compass to a player](publish-content.md#hand-it-to-a-player)
or [add floating text in the lobby](#put-it-into-the-lobby).
The list is a starting point. Add or remove buttons when your games change.

## Choose the buttons yourself

1. Open **Content**. If offered, choose **Install built-in types**.
2. Choose **New** → **Menu** and name it, for example `Games`.
3. If you see **Start with**, choose **Empty**. Under **First item in it**,
   choose an icon or let Studio make an item
   with the same name. Choose **Create menu**.
4. Choose the item in the middle of the chest. In **Text**, enter the
   game's name. Hover over the item or focus it to check the label.
5. Under **When a player clicks it**, choose **Go to a game or a server**.
   Choose the game under **Where to**. Studio finds or creates a route to
   the game's servers in the same draft.

To add another button, choose an empty cell and **Choose an item**.
Set **Nothing** for a label that only shows information. Drag to move or
swap items. With the keyboard, use the arrows to select a cell, Shift
and an arrow to move it, Delete to empty it and Escape to close the panel.
**Copy cell** copies the text and action too. Choose an empty destination.

Choose the chest title to edit the title and row count. Each page needs
at least one item. **Add page** asks for its first item. **More options**
holds page order, languages and a background picture from a font.
The server puts page arrows in free cells in the last row. If needed,
it adds a row, up to six rows in all. On a six-row page, leave one cell
free in the last row for each neighbouring page.

### Put it into the lobby

1. Stand where you want the text in Minecraft. Press F3 and note the three
   numbers after `XYZ`.
2. On the saved menu, under **Players open it with**, choose **Add hologram**
   → **New hologram…**. Name it `Click to play` and choose **Use this new hologram**.
   The new hologram already opens your menu.
3. Choose **Choose a place** and select the lobby under **Place**.
4. Enter **X**, **Y** and **Z**. Add 2 to Y to put the text above your feet.
5. [Publish the changes](publish-content.md#publish-it). Check the destination
   in the review and wait for the lobby to load the new version.
6. In Minecraft, click the floating text, then the item.

**It worked if the menu opens and the item takes you to the right game.**
A later update to just the menu closes open menus and takes effect without a
lobby restart.

## Show every player a list of their own

An installed part can bring a list for players, such as their quests with
what is done and what is missing. Every player sees their own rows.

1. Choose **New** → **Menu** in **Content**.
2. Under **Start with**, choose the list. Its name ends with **for each player**.
   If Studio needs the current built-in types first, choose **Install built-in
   types** right there.
3. Choose **Create menu**, then open it with floating text, a character or an
   item as described here.

A menu shows either pages or a list. You can change that later under **What
players see**. The rows, their pictures and their texts come from the part.
An older menu keeps its pages. Make a new one to show a list.

Many lists also open with a command, such as `/quests`. Switch it off under
**Settings** → **Parts** → the part → **For players**.

## Other ways to open the menu

**Add NPC** works like **Add hologram**. If you choose an existing
[character](../development/kraken-interactions.md#npc) or hologram, Studio
takes you to its editor. Check what it already does before changing the
click to **Open a menu** and choosing your menu.

**Add item** lets players open the menu by using that item. Use a different
item for each menu. One item can only open one menu. Players need it
in their inventory. The lobby doesn't hand it out. Try
[Give it to me in the game](publish-content.md#hand-it-to-a-player) on the
item's page. A new lobby starts with empty inventories.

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
