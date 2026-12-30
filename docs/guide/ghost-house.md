# Try the Ghost House example

You'll start a test round in a dark manor and try to escape before the
last heartbeat. Play alone against the house or let friends play the ghosts.

**You need** [Atoll running](quickstart.md), permission to create and deploy
a game and Minecraft Java Edition. This example is still in development.

## Start a game

1. Open **Games** → **New game** and choose **Ghost House**.
2. Choose **Next: name it**. Under **More options**, set **Game key** to
   `manor` and leave **Seed** at 1 for the first game.
3. Choose **Next: who plays** and allow one player to start.
4. Choose **Make the game**. Check any plan for the items, sounds, face and
   files that Atoll will add. Applying the template again keeps artwork edits.
5. Wait for [all five checks](make-a-game.md#the-five-levels). With default
   settings one bot turns three keys and escapes. In the other test the bot
   stays in the hall and the house wins.
6. For the shroud, models, sounds and face, choose **More actions** →
   **Publish only**, then build and publish the Java pack for that release
   with `pack.build` and `pack.publish`. You can skip this for a first test.
   You'll see a floating skull, vanilla gear and “Caught” above the hotbar.
7. Choose **More actions** → **Try it yourself** to start `game-manor`.
   Check the address and release in the plan. Only the first deployment
   adds a room. To change it later, read `queue.settings.get` and keep
   the other rooms when saving with `queue.settings.set`.
8. Join `game-manor.localhost` on the proxy port in Minecraft. Accept
   the pack if offered.

**It worked if you enter the manor.** Keep the hostname in the address so
the proxy can pick the room. If the name doesn't resolve locally, map it
to `127.0.0.1`. Remote players need a hostname pointing at the proxy.
See [launch commands](open-a-game.md#on-the-command-line) for the terminal steps.

The default room collects ready players for up to two seconds. Once inside,
a lone player waits at most three more seconds for company. Server startup
and downloading the pack can take longer. When you see **You are alone**,
the house has taken the ghost's place.

The house uses darkness, lightning and a short picture when you're caught.
Type `/pictures off` to replace the picture with words and skip lightning.
Use `/pictures on` to restore them. The arena remembers your choice across
reconnects until the process stops. Sound and potion effects still play.

## Haunt or be haunted?

When a second player arrives, you have eight seconds to choose a side.
Right-click **Haunt** in slot 1 or **Be haunted** in slot 2. The pack shows
the shroud's face and a yellow key. Without it, look for a ghast tear and
a gold nugget. Right-click the other item to change your mind. Do nothing
if either side suits you. The draw starts as soon as everyone chooses or
the clock runs out. Solo games and groups playing against the house skip
this question.

The house draws ghosts from volunteers first, then from players who
didn't choose, then from those who chose **Be haunted**. Within each
group, waiting longer since your last turn as a ghost in this match
improves your chances. You see only your own result. If you chose
**Be haunted** and have to haunt, you'll also see “Nobody wanted to
haunt. The house chose you.”

Your wish lasts one round. Leaving before the draw clears it. If you
join or return while the clock is running, choose in the time left.
If only one player remains, the solo wait starts again. A game that
requires a human ghost waits for a second player.

## If you're haunted

Right-click one of the first six items during the first 15 seconds of hiding.
If you let the clock run out, you get **Locksmith** when alone and a random
gift in a group. When alone, scout the floor shown above your hotbar.
At the door slam, right-click the item in slot 1 to use your gift.
The line above the hotbar shows the cooldown.

| Slot | Item | Effect | Cooldown |
| --- | --- | --- | --- |
| 1 | Runner · Dash | Dash where you're looking. | 20 s |
| 2 | Shade · Vanish | Hide yourself and your equipment for 5 seconds. | 45 s |
| 3 | Medium · Sense | Sense the nearest ghost's direction and distance for 5 seconds. You also hear hearts farther away. | 40 s |
| 4 | Locksmith · Trail | Follow a trail towards your key or lock for 5 seconds. You always turn keys twice as fast. | 45 s |
| 5 | Medic · Mend | Heal each haunted player within 5 blocks, including yourself, by 4 hearts. | 60 s |
| 6 | Trapper · Snare | Lay one invisible snare. A trapped ghost slows for 3 seconds and your side learns where. | 50 s |

Your key starts in slot 9. In a game with hidden keys, find it first. Look
for a glint of your colour within six blocks. When **Key nearby** appears,
right-click the floor under the glint. This works even while your gift
recharges. Nobody else can take the key.

Look for the matching glint on a copper wall plate. Face it from within
three blocks. Right-click with slot 9 and keep aiming. A turn takes 3 seconds,
or 1.5 as a Locksmith. Keep a clear view of the glint until the turn ends.
Moving over a block, using another item or taking a hit interrupts you.
Finish before the bell. A turn that ends on the bell is too late.

One haunted player gets three turns. With two or three haunted players,
each gets two. With four or more, each gets one. When the house hunts a
group, everyone gets three. A new colour means a new plate, preferably far
from the last. Check slot 9 again, or find the next hidden key. Alone, the
line above your hotbar tells you which floor to search. While Trail is
active, it also tells you which way to turn. It points straight towards the
target, so look for stairs or a doorway if a wall is in the way.

The boss bar counts turns. Several players can use the same plate. The
target starts at 80% of all turns, rounded up. Completed turns count even
after death. The target falls if deaths or departures make it impossible.
At least one key must turn.

Once the lights come on, run through the garden gate or cellar tunnel.
If you're already there, step back and cross again. Everyone on your side
wins if at least one of you gets out by the end. Against human
ghosts, you can also win if all ghosts fall or their seats expire.

After the draw, disconnecting reserves your seat for 30 seconds by default.
You can return during that time. The hunt or escape deadline ends outstanding
reservations before the game decides who won.

A seat in a lobby is also kept for 30 seconds, but only for the lobby's own
address. If you leave the lobby and join the address of a game, you go to
that game.

## When the house hunts

You have ten seconds after the door slam before the house can appear.
Look for pale cloth by a candle or two bright eyes in the dark. When it
notices you, it stops and turns its face towards you for half a second.
Move now. It passes through floors and walls at half speed. Scratching
warns you which wall. It sometimes pauses at a doorway. Slip past while
your breath still shows.

Break its line of sight, then sneak or stand still. It can hear running
within 16 blocks, walking within 8 and a turning key within 24. It can see
12 blocks down a clear path. After 4 seconds without a clue it searches the
last place for 8 seconds. After 45 quiet seconds it heads towards someone's
part of the house.

Close contact for 8 ticks costs 7 of your 20 health points. It pushes you
away and darkens your view for 2 seconds. It vanishes for 12 seconds when
you're alone. A group shares that time, down to 3 seconds.
Use that time to turn a key. The house usually returns at least 24 blocks
away. If every spot is closer, it waits five more seconds, then takes the
farthest spot nobody can see, at least 12 blocks away.

Shade hides your movement and sound, Medium
senses the house, and Trapper holds it still for 3 seconds.

With the lights on it can catch a walker. Sprint. Swing at the figure or shoot
an arrow through it to buy 15 seconds. The house cannot die. **Get out.**

## If you're a ghost

You're held and blinded during hiding. Hunt with your weapon in slot 1.
Right-click slots 2–5 to use these powers. You can only be killed after the
lights come on. Allies never hurt one another.

| Slot | Power | Effect | Cooldown |
| --- | --- | --- | --- |
| 2 | Shriek | Throw a wisp. It blinds and slows nearby victims for 3 seconds on landing. | 30 s |
| 3 | Soul sight | See the haunted glow for 3 seconds. A hidden Shade stays hidden. | 60 s |
| 4 | Frenzy | Gain strength and speed for 6 seconds. Doors slam behind you. | 45 s |
| 5 | Phantom step | Move up to 8 blocks forward. Walls stop you. | 35 s |

Keep moving. Stay within three blocks of one unfinished plate or active
exit for six seconds and you get a warning. At ten seconds, you vanish.
You can't hit anyone for two seconds, then you reappear at a distant
ghost start.

Win by running out the hunt clock or by keeping everyone from escaping.
If nobody got out, you win when the last haunted player dies or their
reservation expires.

If you die or escape, you watch. A lost soul on the haunted side can look
straight down for one second to knock and flicker a candle. Look up before
trying again. New arrivals after the draw watch too. Results list who
escaped, each player's completed turns and any hidden keys they picked up. The house
resets its doors and lights before you return to the lobby.

## Settings

The seed chooses the layout and the bot route. **Light** → **As on the map** is
the default here. Soul lanterns stay on even when the ghost puts out candles.
**Always bright** keeps Arena rooms bright as the blocks change.
Studio shows each range. Change the cooldowns in seconds with
`runner_cooldown`, `shade_cooldown`, `medium_cooldown`, `locksmith_cooldown`,
`medic_cooldown`, `trapper_cooldown`, `shriek_cooldown`, `sight_cooldown`,
`frenzy_cooldown` and `step_cooldown`.

| How long | Defaults and meaning |
| --- | --- |
| `wish_seconds` | Allow 0–20 seconds to choose a side. Default 8. Set 0 to draw immediately without asking. |
| `hide_seconds`, `hunt_minutes`, `escape_seconds`, `end_seconds` | Hide for 45 s, hunt for 6 min, escape for 120 s, show results for 10 s. Allow at least 4 s for the last catch and the winner. |
| `choice_seconds`, `open_seconds`, `reconnect_seconds`, `knock_seconds` | 15 to choose a gift, 3 to turn a key, 30 to reclaim a seat, 20 between knocks. |
| `shade_seconds`, `medium_seconds`, `locksmith_seconds` | Hiding, sensing and the trail last 5 s each. |
| `trap_seconds`, `shriek_seconds`, `sight_seconds`, `frenzy_seconds` | Slowdown, wisp effects and glow last 3 s each. Frenzy lasts 6 s. |
| `unseen_seconds`, `silence_seconds`, `candle_delay_seconds` | After 30 s unseen a ghost's approach can hush the house for 2 s. Candles relight 4 s after it leaves. |
| `whisper_min_seconds`, `whisper_max_seconds` | After the opening whisper, recurring noises start 40–90 s apart and get more frequent. |
| `heartbeat_fast_ticks`, `heartbeat_slow_ticks` | 8 ticks between close beats, 30 at the edge. There are 20 ticks per second. |

| How many | Defaults and meaning |
| --- | --- |
| `players`, `ghosts` | Allow 1–16 players. In a human hunt, 0 draws one ghost per started eight players. Choose 1–3 to fix the count, capped at half the players. |
| `turns` | 0 scales turns per haunted player with group size as above. Choose 1–4 to set a fixed number. |
| `colours`, `quota` | Use the first 2–4 colours of red, blue, yellow and green. Default 4 colours and 80% of turns. |
| `keys`, `arrows` | 1 gives out keys at the start by default. Choose 0 to hide them for a longer game. Give each survivor 0–5 arrows at escape, normally 2. |

| How strong | Defaults and meaning |
| --- | --- |
| `weapon`, `base_health`, `health` | 0 poker, 1 axe, 2 sickle. Without the pack these are an iron sword, axe and hoe. Each ghost gets 20 health points plus 8 per haunted player at the start. |
| `dash_speed`, `heal_hearts`, `heal_radius` | Dash at 15 tenths of a block per tick. Heal 4 hearts within 5 blocks. |
| `trap_radius`, `trap_slow` | Trigger within 1 block and apply slowness level 3. |
| `shriek_range`, `shriek_radius`, `shriek_slow` | Throw up to 12 blocks, affect a radius of 4 and apply slowness level 2. |
| `frenzy_strength`, `frenzy_speed`, `step_range` | Strength and speed level 1, step up to 8 blocks. |
| `heartbeat_range`, `medium_bonus` | Hear a heartbeat within 24 blocks, 50% farther for a Medium. |
| `candle_range`, `breath_range`, `silence_range` | Candles react within 7 blocks, breath appears within 12 and silence starts near 10. |
| `face` | 1 shows the face for 16 ticks with a scream on capture. Set 0 to turn both off for everyone. |
| `house` | 0 requires a human ghost and at least two people. 1 lets the house hunt a lone player. 2 makes everyone play against the house. Default 1. |
| `drift_speed`, `chase_speed`, `escape_speed`, `wall_percent` | Speeds in tenths of a block per second, 24 searching, 39 pursuing, 46 with lights on. In walls it moves at 50%. |
| `scratch_range`, `scratch_ticks`, `pause_seconds` | Hear wall knocks within 10 blocks every 20 ticks. Door pauses last 3 seconds. |
| `run_range`, `walk_range`, `turn_range`, `see_range` | Hearing and sight in blocks, 16, 8, 24 and 12 respectively. |
| `lose_seconds`, `search_seconds`, `quiet_seconds` | Follow the last clue for 4 s, search for 8 s, drift closer after 45 s of quiet. |
| `touch_range`, `touch_ticks`, `touch_damage`, `touch_dark` | Reach 10 tenths of a block, 8 ticks of contact, 7 points of damage and 2 s of darkness. |
| `gone_seconds`, `banish_seconds` | Gone for 12 s after a touch, divided by the living players but at least 3 s, or 15 s after a hit. |
| `spawn_range`, `return_range` | First appearance at least 12 blocks away. Prefer 24 on return, with the hidden fallback above. |
| `grace_seconds`, `camp_seconds` | Stay absent for the first 10 s. Leave a lock or exit after at most 5 s. |

## For game makers

From source, run commands in the `atoll` folder. Replace the first `atoll`
with `cargo run --locked -p atoll --`.

Run `atoll game new manor --template ghost-house` to get an editable copy.
Follow the [round and winner rules](../../crates/atoll-game-sdk/examples/ghost-house/rules.rs),
[house decisions](../../crates/atoll-game-sdk/examples/ghost-house/house.rs),
[the camping rule](../../crates/atoll-game-sdk/examples/ghost-house/camp.rs),
[world samples](../../crates/atoll-game-sdk/examples/ghost-house/pursuit.rs),
[the moving figure](../../crates/atoll-game-sdk/examples/ghost-house/body.rs),
[shared settings](../../crates/atoll-game-sdk/examples/ghost-house/tuning.rs),
[private powers](../../crates/atoll-game-sdk/examples/ghost-house/abilities.rs)
and [haunting](../../crates/atoll-game-sdk/examples/ghost-house/haunting.rs).
The [asset table](../../crates/atoll-game-sdk/examples/ghost-house/assets.rs)
pairs release keys with vanilla items and sounds. See the
[look folder](../../crates/atoll-game-sdk/examples/ghost-house/look/README.md)
for the models, title HUD and sounds. The
[bot suite](../../crates/atoll-ops/src/games/template/ghost/bots.rs) walks
the generated map. Set `house` to 0 and allow at least two players to test
the draw. Both bots wait for the hunt without choosing a side or a gift.
Both outcomes replay in simulation. The escape also runs on a server.
If you move walls or markers, update the route in `game.json`.
The [balance test](../../crates/atoll-game-sdk/examples/ghost-house/tests/balance.rs)
compares two routes in an open gallery across 32 seeds. Print the table with
`cargo test -p atoll-game-sdk --example ghost-house escape_rates -- --nocapture`.

The house uses two public props. With 16 viewers, showing them costs 64
viewer units. Each glide costs 32 every three ticks. Up to four viewers
with a clear line of sight see two dust samples each. If the host refuses
the body, a four-sample column replaces the trail. The same rules still run.

The guest matches returning players by name, so use trusted admission with
unique names. It checks the key at the start of a turn and tracks aim and movement.
It cannot see a button release or a silent slot change. On reconnect, every
bow draw counts against your arrows, even a cancelled one. Sight checks sample
players in turn, and silence predicts an approach. The bot arena tests the
game with vanilla gear. Try the published pack in a dark hall to check the
eyes and the shroud together. Use two clients to check the worn model and
the catch picture at different UI scales.

## Next

- [Open the gate](lobby.md#open-the-ghost-house-gate) adds a road and a caretaker to the lobby.
- [Write your own rules](game-rules.md) explains the SDK and the bot tests.
