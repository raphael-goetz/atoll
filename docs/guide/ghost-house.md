# Try Ghost House

Play alone against the house or let friends hunt you in a dark manor.
You need [Atoll running](quickstart.md), permission to create and deploy
a game and Minecraft Java Edition.

## Start a game

1. Open **Games** → **New game** → **Ghost House**. Name it and set
   **Game key** to `manor` under **More options**. Leave **Template map**
   selected or [use a map of your own](make-a-game.md#use-a-map-of-your-own).
2. For solo play, choose a map that allows one player and set **Players
   needed** to 1. Choose **Make the game** and review the plan.
3. Wait for [the checks](make-a-game.md#the-five-levels). With the default
   rules, a bot turns three keys and fights the house. In the second round
   it stays at the start and loses.
4. Choose **More actions** → **Try it yourself**. Join
   `game-manor.localhost` on the proxy port. Keep the hostname so the proxy
   can pick the room. See [launch commands](open-a-game.md#on-the-command-line)
   for the terminal steps.

New rooms give friends five seconds to join once enough players are waiting.
A full room starts immediately. For a group that wants to play together,
set **Players needed** to the size of the group. Existing rooms keep their
countdown.

Once the queue picks the group, only those players can join the draw.
If you arrive alone, the game waits three more seconds before the house
hunts you. To turn off the house with `house` set to 0, set **Players
needed** to at least two. If only one player reaches the arena, the game
waits up to 30 seconds for a second player, then ends the start without a
score. A connected player returns to the same queue if the room still has
space and admission allows it.

For the models, sounds and catch picture, choose **Publish only** first,
then build and publish the Java pack for that release with `pack.build` and
`pack.publish`. Accept the pack when you join. Look for the skull on the
brass key, the blue edge of the sickle and the three flames on the candlestick.
Without the pack you see vanilla gear and a skull. Type `/pictures off` to
skip the picture and lightning.

## Play a round

The game draws ghosts at random. The longer since you last played a ghost
on this server, the better your chances. The server remembers up to 16
recent rounds for this game and forgets them on restart.
Right-click a kit in slots 1–4 during the first 20 seconds or get one at random.
The haunted can run while the ghosts wait blind.

**Haunted** — Listen for ticking within eight blocks and look for sparks
within four. Right-click a vault with a key in slot 9 and keep aiming for
three seconds without moving. A hit, a step away or a glance aside stops the turn.
Walk over fallen keys to pick them up. At 75% of the keys, the lamps light
up and you gain up to four hearts and a candlestick in slot 2.
The lights end Mist and Vanish.
Kill every ghost within two minutes to win.
Against the house, swing or right-click with the candlestick when the
figure comes close. Three strikes win, and each drives it away for eight seconds.

**Ghost** — Follow the sound of turning keys and strike with the sickle in
slot 1. Three hits kill. You win if you catch everyone, keep the manor dark for eight minutes
or survive the two minutes of light.

Dead players and late arrivals watch. A disconnect holds your seat for
30 seconds, then leaves your keys at your last safe spot. A ghost with
time left on that reservation still counts when the clock runs out.
If everyone leaves, the round ends at once.

## Kits

Right-click slot 1 if haunted or slot 2 if a ghost. The icons below
appear when you accept the pack.

| Side | Kit | Icon | Power | Rest |
| --- | --- | --- | --- | --- |
| Haunted | Agility · Sprint | Winged boot | Run very fast for 4 s. | 20 s |
| Haunted | Agility · Leap | Skull popping out of a box | Leap towards your aim and land safely. | 14 s |
| Haunted | Escape · Vanish | Red cloak | Hide for 5 s or until you turn a key or hit. | 35 s |
| Haunted | Escape · Smoke | Bomb with a lit fuse | Blind and slow ghosts within 6 blocks for 3 s. | 35 s |
| Ghost | Agility · Dash | Diving bat | Glide up to 10 blocks, stopping at walls. | 14 s |
| Ghost | Agility · Rush | Heart in blue flames | Run faster for 6 s as hearts beat louder. | 28 s |
| Ghost | Escape · Mist | Purple urn | Hide and move quickly for 5 s. Neither side can hit the other through mist. | 35 s |
| Ghost | Escape · Shriek | Screaming skull | Push, blind and slow others within 8 blocks for 2 s. Ghosts are safe in the dark. Lamps go out for 5 s. | 30 s |

## Settings

| Rule | Range | Default |
| --- | --- | --- |
| `ghosts` | 0–3 | 0 draws one per started eight players |
| `keys` | 0–4 each | 0 gives 4 to a lone haunted player, 3 each to 2–4, otherwise 2 each |
| `quota` | 50–100% | 75% of dealt keys, rounded up |
| `hide_seconds` | 10–60 | 20 |
| `night_minutes` | 3–20 | 8 |
| `lights_seconds` | 60–300 | 120 |
| `turn_seconds` | 1–10 | 3 |
| `ghost_damage` | 2–20 points | 7 |
| `ghost_health` | 4–40 points per living haunted player | 16, shared across ghosts with at least 20 each |
| `darkness` | 0 off, 1 on | 1 |
| `house` | 0 never, 1 alone, 2 always | 1 |
| `rest_percent` | 50–200% of each rest | 100% |

## Map places

Follow the [table of places](make-a-game.md#places-for-ghost-house) for
names, counts and where to stand. Allow at least one key block per haunted
player. Everyone on that side gets the same number of keys. Fewer places
can mean fewer keys per player.

The [bot walk](../../crates/atoll-ops/src/games/template/ghost/bots.rs)
uses the saved floors, stairs and doors. The map picker checks the path
from `haunted_1` to each key block marker on the saved map. Once you
choose the game settings, Atoll checks routes from every haunted start
the room can use.

If vaults can block one another, Atoll stores up to ten playable layouts
for the largest deal. The game draws again from those layouts if its
first draw falls outside them. Smaller groups can use part of a layout.
The search is limited and can miss a valid combination. Leave a path
around vaults and avoid relying on one as a step.

The bots then play one draw. When the house never hunts, a second bot
plays the ghost. A custom [bot script](game-rules.md#write-a-bot-script)
replaces that walk. The map still has to pass the route check.

Games made with the earlier Ghost House keep their running version. Their
**Rules** tab is read-only. Make a new game to use these rules.

To edit the [round](../../crates/atoll-game-sdk/examples/ghost-house/rules.rs),
run `atoll game new manor --template ghost-house`.
See [Write your own rules](game-rules.md) or
[open the lobby gate](lobby.md#open-the-ghost-house-gate).
