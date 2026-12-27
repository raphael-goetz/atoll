# Test bots

`atoll-bots` puts players on a running network and steers them from a file.
Use it to see players, chat, commands and games in Studio without a Minecraft
client. It joins without an account, so it works only with a network started
by `atoll up --offline-dev`, which accepts loopback players only.

1. Build the tool from a source checkout and start an isolated network.

   ```sh
   cargo build -p atoll-testkit --bin atoll-bots
   ./atoll up --offline-dev --data-dir DIR
   ```

2. Start the bots in a second terminal. They join in the order of `--names`.

   ```sh
   touch commands.txt
   target/debug/atoll-bots --host 127.0.0.1:25565 \
     --names Staff1,Player1 --commands commands.txt
   ```

3. Append commands in a third terminal. Each complete line runs once.

   ```sh
   echo 'Player1 say Hello' >> commands.txt
   echo 'Staff1 command list' >> commands.txt
   echo 'quit' >> commands.txt
   ```

Lines already in the file run too, so start with an empty file. A file that
got shorter is read from its start again. Each line waits for the previous
one to finish, including `walk`, `go` and `wait`. Only `wander` runs in the
background.

`--locale TAG` sets the language of all bots, `en_us` by default. Start the tool
twice with different names to compare two languages.

`--packs accept` answers resource pack offers as loaded, without downloading
them; the default is `decline`. The packs of published content are required,
so a bot that declines one while it joins or changes servers is disconnected.
Use `accept` on a network with such a pack.

A bot answers at once. A Minecraft client needs seconds to download and apply
a pack, and more to show the next world. `--pack-delay MS` accepts a pack at
once and reports it as loaded after this time, and `--load-delay MS` does the
same for the world after each join and switch. Use both to test a rollout as
a player sees it, for example with `--packs accept --pack-delay 5000
--load-delay 2000`. The proxy waits 20 seconds for a pack and then ends the
connection.

`--stay SECS` ends the run after that time. The bots also leave on `quit`, Ctrl-C and SIGTERM. The exit code is 0 unless
no bot could join.

`--text-filtering` makes every bot of the run ask for filtered text. A real
client does that when the profanity filter of its Microsoft account is on. The
bots must read the same chat with and without it, see
[Troubleshooting](troubleshooting.md#masked-chat).

`--chat-mode MODE` sets the chat visibility from a client's options for every
bot: `enabled` (the default), `commands` or `hidden`. With the last two, a
server sends no player chat to the bot, only system messages. The bot does not
hide anything itself, so a `chat` line shows that the server sent it.

## Commands

| Line | Effect |
|---|---|
| `NAME say TEXT` | Send a chat message. |
| `NAME command TEXT` | Run a command, written without the slash. |
| `NAME chat-mode MODE` | Change the chat visibility, until the bot leaves. The modes are those of `--chat-mode`. |
| `NAME look YAW PITCH` | Turn to these angles in degrees. |
| `NAME face X Y Z` | Look at the centre of this block. |
| `NAME walk DX DZ` | Walk this far at walking speed, at most 256 blocks. |
| `NAME go X Y Z [sneak\|walk\|run]` | Find a route to this block or a place to stand beside it. With `all go`, the bots set off together. |
| `NAME wander [sneak\|walk\|run]` | Explore until the next command for this bot. Prefer new places, pause to look around and run away after losing health. |
| `NAME jump` | Jump on the spot. |
| `NAME click SLOT [left\|right\|shift]` | Click a slot of the open window, or of the inventory if none is open. |
| `NAME close` | Close the open window. |
| `NAME hotbar 0-8` | Select a hotbar slot. |
| `NAME use` | Use the held item, without a target block. |
| `NAME use-on X Y Z` | Turn to the upper side of this block and use the held item on it. |
| `NAME sneak on\|off` | Hold or release the sneak key. |
| `NAME attack ENTITY` | Attack an entity by its ID, see `seen` and `mob`. For an ID from a `mob` line, the bot first turns to the middle of that box, because the view decides which box is hit. |
| `NAME interact ENTITY` | Use an NPC, hologram or piece of furniture by its ID, see `npc`, `hologram` and `mob`. For an ID from a `mob` line, the bot turns to that box by itself. Look at an NPC or hologram first. |
| `NAME answer NUMBER` | Press a button of the open dialogue, counted from 0. |
| `NAME respawn` | Leave the death screen. |
| `NAME leave`, `NAME join` | Disconnect, or connect again to `--host`. |
| `wait SECS` | Pause the file. |
| `quit` | Disconnect every bot and end. |

`all` in place of a name means every connected bot, or with `join` every
bot that is not connected. Empty lines and lines that start with `#` are
skipped.

Use whole block coordinates for `face` and `go`. For `go`, name the block
at the bot's feet or the floor to stand on. If the bot cannot get there it
tries a square directly beside the target at the requested height. Check
the position in `arrived` to see where it stopped.

`go` and `wander` default to `walk`. On level ground, `sneak`, `walk` and
`run` cover about 1.3, 4.3 and 5.6 blocks per second at 20 steps per second.
The bot uses only the blocks its server has sent. It can climb a one-block
step, straight stairs, slabs and simple ladders, drop up to three blocks and
pass through open doors and gates. It clicks a closed wooden door and waits
for it to open. It avoids fire, lava and deep water. A teleport or a change
that blocks the next step makes it plan again. A search for a destination
stops at 4,096 squares. For long routes, give a series of closer targets.

`wait` and commands for other bots let a bot keep wandering. After a hit it
runs for four seconds away from the nearest visible player, or from the spot
where it lost health if nobody is in sight. The next command for that bot
lets it finish a climb or drop first. Try these lines on the lobby platform.

```text
Player1 go 3 64 0
Player1 wander sneak
wait 10
Player1 face 0 63 0
```

`walk` keeps its height and goes in a straight line, so use it on level,
open ground. The server corrects a bot that walks into a wall, which ends
the walk with an `error`. Bots do not simulate knockback or unplanned falls.

## Events

Each event is one line on standard output: UTC time, bot name, kind and JSON.
Text is plain, without colors.

```text
21:04:11.532 Player1 chat {"sender":null,"text":"<Staff1> Hello"}
```

| Kind | Meaning |
|---|---|
| `joined` | On the network: own entity ID, dimension, game mode, position. |
| `switched` | The proxy moved the bot to another server, with the same data. |
| `moved` | The server moved the bot; with the dimension if that changed. |
| `arrived` | The bot finished a route. Includes its position and, for `go`, the requested target. |
| `stuck` | A route failed, with the reason and the bot's position. The file continues. A wandering bot tries again. |
| `near` | Another player is within 16 blocks. Shows the player's name (or UUID if unknown), position and distance, at most once per second per player. |
| `chat` | A player's message. In offline mode `sender` is usually null and the text starts with the name, as in `<Player1> Hello`. |
| `system` | A message without a player, including command answers. |
| `actionbar`, `title`, `bossbar` | Text on the screen. Repeats are left out. |
| `window` | Contents of a window or the inventory: ID, kind, title, filled slots. |
| `slot` | One slot changed later. |
| `npc` | The name of an NPC, with its entity ID, position and the skin's texture in the pack, or null for the default look. With `removed` it left view. |
| `hologram` | The lines of a floating text, with its position and the entity ID to click, or null if it has no action. With `removed` it left view. |
| `dialogue` | A dialogue opened, with title, text and the labels of its buttons. With `closed` the server closed it. |
| `closed` | The server closed the window. |
| `gamemode`, `health`, `died` | The bot's own state. |
| `camera` | The entity the bot looks through; `own` is true for itself. |
| `ground` | The block just below the feet and its position; `block` is null for air. Printed after the server placed the bot, and when a walk or a change leads to another kind of block. |
| `seen`, `gone` | A player entered or left view, with its entity ID. |
| `mob` | A custom mob, or another actor with hitboxes such as a piece of furniture, entered view: the entity IDs of its boxes and the position of the first one. Needs `--packs accept`. |
| `mob_gone` | It died, was removed, was turned or left view, with the same IDs. |
| `seat` | The bot sat down on this entity (`taken`) or left it. |
| `pack` | A resource pack offer with the answer given, or a removal. |
| `download` | An accepted pack that this bot did not have yet. A client keeps packs by ID and hash, also after it left. |
| `sound` | A sound started, with its name, volume slider and position, or the entity it follows. With `stopped`, sounds of this name and slider ended; null means all. |
| `kicked` | The server ended the connection, with its reason. |
| `left` | The bot disconnected. |
| `error` | A line that could not be read or done. The name is `-` if it belongs to no bot. |

## Place and use furniture

`use-on` places a piece on a block, and the `mob` line names its boxes. The bot
turns to a box before it clicks it, so this needs no `look`. If something stands
between them, move the bot first. A turned piece is a new `mob` with new IDs.

```sh
echo 'Player1 use-on 3 63 0' >> commands.txt    # slot, mob
echo 'Player1 interact 1042' >> commands.txt    # moved, seat, if the piece has one
echo 'Player1 sneak on' >> commands.txt         # stands up: seat, moved
echo 'wait 1' >> commands.txt
echo 'Player1 interact 1042' >> commands.txt    # turns it: mob_gone, mob
echo 'Player1 sneak off' >> commands.txt
echo 'Player1 attack 1044' >> commands.txt      # removes it: mob_gone, slot
```

To turn a piece, the bot must sneak with an empty hand; select a free slot with
`hotbar`. The `wait` lets the bot arrive where it stood before, and the server
takes uses of one piece within a quarter of a second for one press. A refused
click prints its reason as `system`.

## Check the floor

`walk` continues over a missing floor, which shows in the `ground` line. On a
fresh `atoll up` network it names the platform that every lobby without a map
has, and `Player1 walk 6 0` leads off its edge:

```text
Player1 ground {"position":[0,63,0],"block":"stone"}
Player1 ground {"position":[5,63,0],"block":null}
```

## Check published content

These lines show what a content author looks for after
[publishing](publish-content.md). They were recorded on a local test host on
23 December 2026; `…` shortens IDs and digests.

The proxy offers the pack of the new release. `in_play` is false while the
bot joins or changes servers:

```text
01:53:19.751 Player1 pack {"id":"06f388a4-…","url":"http://127.0.0.1:28180/packs/9438855e….zip","required":true,"prompt":null,"in_play":false,"answer":"accept"}
```

The bot moved to the replaced lobby. A `window` line with `id` 0 follows for
the inventory there, which starts empty:

```text
01:53:19.788 Player1 switched {"entity":1,"dimension":"minecraft:overworld","gamemode":"adventure","position":[0.5,64.0,0.5]}
```

A delivered item arrived. `window` 0 is the inventory, and slots 36 to 44 are
the hotbar. `item` is the vanilla material, `name` the item's own name:

```text
01:53:32.510 Player1 slot {"slot":36,"item":"paper","count":1,"name":"Pass","window":0}
```

A menu opened, with its title and filled slots. The slots after the menu's
own rows are the player's inventory, here the two items in the hotbar:

```text
01:53:37.555 Player1 window {"id":1,"kind":"generic_9x1","title":"Hook works","slots":[{"slot":0,"item":"paper","count":1,"name":"Yes"},{"slot":36,"item":"paper","count":1,"name":"Pass"},{"slot":37,"item":"paper","count":1,"name":"VIP pass"}]}
```

A sound started. Servers play the sounds of a release only to players whose
client reported the pack as loaded, so this check needs `--packs accept`:

```text
01:53:19.813 Player1 sound {"name":"demo:waves","channel":"ambient","volume":1.0,"pitch":1.0,"entity":1}
```

This sound follows the player, so the line names the bot's own `entity`. A
sound at a fixed place has a `position` instead.

An NPC and its dialogue. The first line has the entity ID for the click. The
bot has to stand near the NPC and look at it:

```sh
echo 'Player1 look 0 0' >> commands.txt
echo 'Player1 interact 1042' >> commands.txt
echo 'Player1 answer 1' >> commands.txt
```

The tool does not print item cooldowns, what the server did with a use or a
click, block changes away from the bot's feet, sidebars, or entities other
than players, mobs, furniture, NPCs and holograms. It never downloads the pack, so it
cannot tell whether a model,
texture or recording is right. Check those with a Minecraft client.
