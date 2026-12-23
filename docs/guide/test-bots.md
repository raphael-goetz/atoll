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
got shorter is read from its start again. Lines run one after another: a walk
or a `wait` holds up the lines after it.

`--packs accept` answers resource pack offers as loaded, without downloading
them; the default is `decline`. `--stay SECS` ends the run after that time.
The bots also leave on `quit`, Ctrl-C and SIGTERM. The exit code is 0 unless
no bot could join.

## Commands

| Line | Effect |
|---|---|
| `NAME say TEXT` | Send a chat message. |
| `NAME command TEXT` | Run a command, written without the slash. |
| `NAME look YAW PITCH` | Turn to these angles in degrees. |
| `NAME walk DX DZ` | Walk this far at walking speed, at most 256 blocks. |
| `NAME jump` | Jump on the spot. |
| `NAME click SLOT [left\|right\|shift]` | Click a slot of the open window, or of the inventory if none is open. |
| `NAME close` | Close the open window. |
| `NAME hotbar 0-8` | Select a hotbar slot. |
| `NAME use` | Use the held item, without a target block. |
| `NAME attack ENTITY` | Attack an entity by its ID, see `seen` and `mob`. For a mob, first turn to it with `look`: the view decides which box is hit. |
| `NAME respawn` | Leave the death screen. |
| `NAME leave`, `NAME join` | Disconnect, or connect again to `--host`. |
| `wait SECS` | Pause the file. |
| `quit` | Disconnect every bot and end. |

`all` in place of a name means every connected bot, or with `join` every
bot that is not connected. Empty lines and lines that start with `#` are
skipped.

A bot does not know the blocks around it. `walk` keeps its height and goes in
a straight line, so use it on level, open ground. The server corrects a bot
that walks into a wall, which ends the walk with an `error`. Bots do not fall
and are not pushed by hits.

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
| `chat` | A player's message. In offline mode `sender` is usually null and the text starts with the name, as in `<Player1> Hello`. |
| `system` | A message without a player, including command answers. |
| `actionbar`, `title`, `bossbar` | Text on the screen. Repeats are left out. |
| `window` | Contents of a window or the inventory: ID, kind, title, filled slots. |
| `slot` | One slot changed later. |
| `closed` | The server closed the window. |
| `gamemode`, `health`, `died` | The bot's own state. |
| `camera` | The entity the bot looks through; `own` is true for itself. |
| `seen`, `gone` | A player entered or left view, with its entity ID. |
| `mob` | A custom mob, or another actor with hitboxes, entered view: the entity IDs of its boxes and the position of the first one. Needs `--packs accept`. |
| `mob_gone` | It died, was removed or left view, with the same IDs. |
| `pack` | A resource pack offer with the answer given, or a removal. |
| `kicked` | The server ended the connection, with its reason. |
| `left` | The bot disconnected. |
| `error` | A line that could not be read or done. The name is `-` if it belongs to no bot. |
