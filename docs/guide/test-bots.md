# Try your network with test bots

At the end, players that are programs walk and chat on your network, and you see
them in Studio. You need no Minecraft. You need the source code of Atoll, Rust
and [an unpacked Atoll](quickstart.md) on your computer.

The bots have no Minecraft account. So they can join only a network that you
start with `--offline-dev`. Such a network accepts only players from the same
computer. Do not use it for real players.

To test a game with bots, you do not need this page. Open the game in **Games**
and let Studio [test it](make-a-game.md).

## Start the bots

1. In the folder of the source code, build the tool.

   ```sh
   cargo build -p atoll-testkit --bin atoll-bots
   ```

2. Stop every other Atoll on this computer: it uses the same ports. Go into the
   folder with the program `atoll`. Create an owner account for a test network
   in a folder of its own, then start the network.

   ```sh
   ./atoll auth bootstrap --data-dir "$HOME/atoll-bot-test"
   ./atoll up --offline-dev --data-dir "$HOME/atoll-bot-test"
   ```

3. Open a second terminal in the folder of the source code. Start two bots.

   ```sh
   touch commands.txt
   target/debug/atoll-bots --names Staff1,Player1 --commands commands.txt
   ```

4. Open Studio at `http://127.0.0.1:8080/` and sign in as `owner`. Under
   **Players**, both bots are online.

If your network has its own resource pack, add `--packs accept` in step 3.
Without it, the bots cannot stay.

## Tell the bots what to do

Open a third terminal in the same folder. Add one line to `commands.txt` for
each thing that a bot shall do.

```sh
echo 'Player1 say Hello' >> commands.txt
echo 'Staff1 command list' >> commands.txt
echo 'Player1 wander' >> commands.txt
```

| Line | What happens |
|---|---|
| `Player1 say Hello` | The bot writes in the chat. |
| `Player1 command list` | It runs a command. Leave out the slash. |
| `Player1 walk 5 0` | It walks five blocks to the east. |
| `Player1 go 3 64 0` | It finds a way to this block. |
| `Player1 wander` | It walks around until its next command. |
| `Player1 use` | It uses the item in its hand. |
| `Player1 leave` | It leaves the network. `join` brings it back. |
| `all say Hello` | Every bot does it. |
| `wait 10` | The file pauses for ten seconds. |

The second terminal shows what each bot sees, one line for each event:

```text
21:04:11.532 Player1 chat {"sender":null,"text":"<Staff1> Hello"}
```

## Stop the bots

```sh
echo 'quit' >> commands.txt
```

Delete the file with `rm commands.txt` before you start the bots again.
Otherwise they repeat every line.

The [test bot reference](../development/test-bots.md) has all options, commands
and events. It also shows how to check furniture, menus and published content.
