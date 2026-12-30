# Try your network with test bots

You'll see two test players in Studio and tell them to walk and chat.
They run on your computer without a Minecraft client.

**You need** Rust, the Atoll source code and [an unpacked Atoll archive](quickstart.md#start-from-an-archive).
For a game template alone, use [Studio's built-in tests](make-a-game.md) instead.

> **Careful.** Bots have no Minecraft accounts. The test network uses
> `--offline-dev`, which accepts any name from this computer. Use a fresh
> data folder, separate from your real network.

## Start the bots

1. In the folder of the source code, build the tool.

   ```sh
   cargo build -p atoll-testkit --bin atoll-bots
   ```

2. Check that the [default ports](terminal.md#use-other-ports) are free.
3. In the folder with the unpacked program, create the owner for a new test
   network. Choose a different folder if `atoll-bot-test` already exists.

   ```sh
   ./atoll auth bootstrap --data-dir "$HOME/atoll-bot-test"
   ```

4. Start that network from the same folder.

   ```sh
   ./atoll up --offline-dev --data-dir "$HOME/atoll-bot-test"
   ```

5. In a second terminal, open the source folder. Use a fresh command file.
   If `commands.txt` already exists, choose another name throughout.

   ```sh
   touch commands.txt
   target/debug/atoll-bots --names Staff1,Player1 --commands commands.txt
   ```

6. Open Studio at `http://127.0.0.1:8080/` and sign in as `owner`.

**It worked if Staff1 and Player1 both appear online under Players.**

If your network has its own resource pack, add `--packs accept` in step 5.
Without it, the bots cannot stay.

## Tell the bots what to do

Open a third terminal in the same folder. Add one line to `commands.txt` for
each action.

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
21:04:11.532 Staff1 chat {"sender":null,"text":"<Player1> Hello"}
```

## Stop the bots

```sh
echo 'quit' >> commands.txt
```

Stop the test network with Ctrl-C in its terminal. Use a new command file
for the next run. The bots replay every line already in the file, including
`quit`.

## Next

- [Test bot reference](../development/test-bots.md) lists commands and events for menus, furniture and content.
- [Make a game](make-a-game.md) tests whether bots can win a round.
