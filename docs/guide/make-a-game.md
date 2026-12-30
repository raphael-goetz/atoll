# Make a game in Studio

You'll make a game from a template, watch bots test it and open it to
players. You can change the rules later while people finish their rounds.

**You need** [Atoll running](quickstart.md) and a Studio account that can
make and publish games, such as **Owner**. From source, run
`cargo xtask games` once and start Atoll in the repository. An archive
already includes the four templates. Using them needs no compiler,
external service or AI model.

## In Studio

1. Open **Games**.
2. Choose **New game**.
3. Pick a template. **Parkour** is already picked, and you can play it alone.

![Capture shows two flags, Ring shows an arena and Parkour shows a path of steps](../../crates/atoll-site/pictures/studio-new-game.webp)

These three cards show how many people can play. Parkour starts with one, Capture and Ring need two.

| Template | How to win |
| --- | --- |
| **Parkour** | Run through the checkpoints in the shortest time. |
| **Capture** | Hold the hill until your team reaches the points target. |
| **Ring** | Push the other team out of the ring and win the most rounds. |
| **Ghost House** | Turn keys to light the manor and fight the ghosts, or hunt the haunted. See the [example in development](ghost-house.md). |

## Name it and test it

1. Choose **Next: name it**.
2. Enter a name, such as `Sky Steps`. Under **More options** you can set a
   **Game key**, the short name players can type after `/play`.
3. Choose **Next: who plays**.
4. Set **Players needed** to the minimum to start. For solo Parkour use 1.
5. Set **Places per round** to the most players you want in one round.
6. Press **Make the game**. Atoll prepares the game and its map, then bots
   play a test. Nobody can join it yet.

**It worked if the page says “Tests passed, ready to open”.**
If a check fails, find it in [the five checks](#the-five-levels) below.

<a id="let-players-in"></a>
## Open the game

1. Choose **Open to players**.
2. Check the address and the number of players per round.
3. Confirm with **Open to players**. Atoll publishes the game and opens its
   waiting room.
4. In the lobby, type `/play` and click your game.

**It worked if you enter the waiting room or the round starts right away.**
To change the countdown, open a previous release or check why the room
won't start, see [Let players in](open-a-game.md).

## Change the rules later

1. On the game's **Rules** tab, change a number or a kit. For
   Parkour, try increasing **Runs per player** from 2 to 3. If a value
   doesn't fit, the field explains why when you leave it.
2. Choose **Update for players** at the top of the page.
3. Check every change in the dialog. Publishing includes the whole draft,
   even entries that don't belong to the game.
4. Choose **Update**. Atoll saves your rules, tests them, publishes the
   version and starts it for new rounds.

Watch the version at the top of the game page. You can visit other pages
in Studio while you wait. Closing or reloading Studio stops the update
after its current step. Choose **Update for players** to continue. Atoll
can reuse a passing test for the same version.

## If an update stops

Players keep their previous version if a test or startup fails, someone
else changes the game, or you need approval or more permissions.

- If bots fail, correct the problem in **Rules**. Choose **Save rules**,
  then **Test with bots**. Changing a kit, rule, map or game code means you
  need a new passing test before you can publish.
- If someone else edited the game, check their changes before saving yours.
- If you need approval, the page tells you who can continue.

## Take single steps

Open **More actions** on the game to see which steps are available.

| Action | Result |
| --- | --- |
| **Rename** | Change **Game name**. Players see it when you open the new version. |
| **Test with bots** | Check the saved rules without opening them to players. |
| **Publish only** | Save a release. Players keep the earlier version until you open the new one. |
| **Try it yourself** | Start a development copy. A game with the key `hill` gets the server group `game-hill`. |
| **Open an earlier version** | Choose a previous publication for new rounds. |

## The five levels

| Check | What passing means |
| --- | --- |
| Definition | The game settings are valid and fit together. |
| Build | Atoll found the exact game code named by those settings. |
| Startup | A server started a round with that code. |
| Playability | Bots reached the goal. The other test ended with the named opponent winning, or with no winner if none was named. Replays agreed. |
| Release | All checks passed. You can submit the draft. |

A game that starts but can't be won passes Startup and fails Playability.
If the test hit a limit, the report names it.

Atoll deletes the test world afterwards. Tests give no rewards and save no
results. Development games made from templates record results under
`dev.<key>`. They never count towards released game records, even with the
same game name. No server pays out rewards.

<a id="give-players-something-to-do"></a>
<a id="give-a-game-a-service-secret"></a>
For custom code, see [player interactions](game-rules.md#give-players-something-to-do)
and [service secrets](game-rules.md#give-a-game-a-service-secret).

## Next

- [Let players in](open-a-game.md) covers the waiting room and launch commands.
- [Make a lobby menu](menu-actions.md) adds a button for your game.
- [Write your own rules in Rust](game-rules.md) shows how to replace a template's code.
