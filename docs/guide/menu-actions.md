# Make a lobby menu that sends players to games

At the end, players click a text in the lobby, a menu opens and they choose a
game. The menu can also show how many players are online, start a server and
give a kit.

You need the role **Administrator** in the network, and a game that is
[open to players](make-a-game.md#let-players-in).

## Set it up

In several fields Studio wants an ID and has no list to choose from yet:

- An entry in **Content** has a **Content ID**. It starts with `cnt_`. Save the
  entry, open **Technical details** and copy it.
- A server has a **Server ID** and a **Template ID**. Open **Servers**, then the
  server, then **Technical details**.

Enter each text twice: under its language, such as `en`, and under **Packaged**,
which players see if no language fits.

### Name the destination

1. In Studio, open **Content**. If the page offers **Install built-in types**,
   choose it.
2. Choose **New**, then **Network setting**.
3. Under **Routes**, type a name into **New key**, such as `arcade`, and choose
   **Add key**.
4. Paste the **Server ID** of the game's server. It starts with `grp_`.

### Make the menu

1. Create an item for each icon.
2. Choose **New**, then **Menu**. Enter a title and the number of rows.
3. Under **Slots**, fill in **Index**, the place in the menu: 0 is the top left,
   9 starts the second row. Paste the Content ID of the icon into **Item** and
   enter the label.
4. Open **More options**, choose **Add action**, then the **Kind**. For a label
   without an action, leave this out.
5. Choose **Add item** for the next slot.

| The player | Set in the slot |
| --- | --- |
| sees who is online | The label `<online:int> online` and no action |
| goes to a game | **Transfer**, with the Content ID of your network setting as **Network** and `arcade` as **Route** |
| gets a kit | **Give kit**, with the Content ID of the [kit](menu-buttons.md#give-a-kit) |
| starts a server | **Run operation**, with `group.scale` as **Operation** and, under **Parameters**, the key `replicas` with the number 1. [Approve it](menu-buttons.md#approve-an-operation) first. |

### Put it into the lobby

1. In Minecraft, stand in the lobby where the text shall float and press F3.
   Note the three numbers after `XYZ`.
2. In Studio, choose **New**, then **Hologram**, and enter a line such as
   `Click to play`.
3. Open **More options** and choose **Add on click**. Set **Kind** to **Open
   menu** and paste the Content ID of the menu.
4. Choose **Add placements**, then **Add item**. Set **Kind** to **Template**
   and paste the **Template ID** of the lobby.
5. Under **Position**, enter the three numbers. Add 2 to the second one, so that
   the text floats at head height.
6. Publish the changes. The review names the server behind each route: check
   that it is the right one. The lobby restarts and shows the text.

A character works too. See the
[examples](../development/kraken-interactions.md#npc).

An item can also open the menu: add it in the menu under **More options**,
**Opened by**. It works only for a player who has it, and nothing in the lobby
gives it out. To try it, use **Give it to me in the game** on the page of the
item. It is gone when the lobby restarts.

If you later change only the menu, it changes at once and open menus close.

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
| A dash instead of a number | Wait a few seconds after the server started. The rank is always a dash: Atoll has no ranks yet. |
| `This destination is not available right now.` | Check that the game has a running server and belongs to the same environment as the lobby. |
| `There is no free place right now.` | Start more servers for the game. |
| `The game queue is full or locked. Returning to a lobby.` | Try again when the next round opens. |
| `The arena could not start this round. Returning to a lobby.` | Read `failures` in `queue.inspect`. |
| `Your place in the game queue expired. Returning to a lobby.` | Choose the game again. |
| `You are not allowed to do that.` | A server module refused it. |

The messages of kits and operations are in [Give a kit or run an operation from
a menu](menu-buttons.md#if-something-does-not-work).
