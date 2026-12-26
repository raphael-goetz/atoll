# Ghost House

Two to sixteen players enter a dark manor. The ghosts start in the attic.
Everyone else starts with a coloured key and one chance to get out together.
Listen for a quickening heartbeat. When the candles go out, hide.

## Start a game

1. In Studio, open **Games**, choose **Ghost House**, and give it a key such
   as `manor`. Leave the seed at 1 for a first game. From a source checkout,
   run `cargo xtask games` before starting Atoll.
2. Select **Review the new game**. The plan lists the items, sounds, face and
   files it will add. Applying it again keeps edits to that artwork.
   Select **Apply**, then **Test with bots**. Check
   all five levels. The bots open a lock and escape. In the other script the
   ghost catches the last player.
3. For the shroud, models, sounds and face, **Publish** the game, then run
   `pack.build` and `pack.publish` with that release ID. For a first run
   without a release, skip this step. You'll see vanilla items, hear vanilla
   sounds and see “Caught” on capture.
4. **Deploy to development** starts `game-manor`. Check the release in the plan.
   Use `game.get` to find its
   `group_id`. Read `queue.settings.get`, then use `queue.settings.set` to
   [map a host name to the group](../architecture/game-host.md#delivery-and-durable-results)
   in a matchmaking room. For a first game, set two teams of one in the queue.
   The game draws its own roles.
5. Join that host name with two Java clients. Accept the pack if offered.
   [Make a game](make-a-game.md) covers the same
   steps from the command line.

The house uses darkness, lightning and a short picture when you're caught.
Type `/pictures off` to replace the picture with words and skip lightning.
Use `/pictures on` to restore them. The arena remembers your choice across
reconnects until the process stops. Sound and potion effects still play.

## If you're haunted

Right-click one of the first six items during the first 15 seconds of hiding, or let
the game choose. When the hunt begins, right-click slot 1 to use your gift.
The item and the line above your hotbar show the cooldown.

| Slot | Kind | Gift | Cooldown |
| --- | --- | --- | --- |
| 1 | Runner | Dash where you're looking. | 20 s |
| 2 | Shade | Hide yourself and your equipment for 5 seconds. | 45 s |
| 3 | Medium | Sense the nearest ghost's direction and distance for 5 seconds. You also hear hearts farther away. | 40 s |
| 4 | Locksmith | Follow a trail towards your key or lock for 5 seconds. You always turn keys twice as fast. | 45 s |
| 5 | Medic | Heal each haunted player within 5 blocks, including yourself, by 4 hearts. | 60 s |
| 6 | Trapper | Lay one invisible snare. A trapped ghost slows for 3 seconds and your side learns where. | 50 s |

Your key starts in slot 9. In a game with hidden keys, find it first. Look
for a glint of your colour within six blocks. When **Key nearby** appears,
right-click the floor under the glint. This works even while your gift
recharges. Nobody else can take the key.

Find the matching glint on a wall plate. Face it, use the key in
slot 9 and keep still for 3 seconds. Looking away, moving over a block, using
another item or taking a hit interrupts you.

The boss bar counts keys turned. Several people can use the same plate.
The target starts at 80% of the haunted, rounded up. It falls if deaths or
departures make it impossible. At least one key must turn.

When the clock strikes, run to the garden gate or the cellar tunnel. Or use
your new sword and bow to bring down the ghosts. Everyone on your side wins
if all ghosts fall or leave, or if at least one of you escapes by the end.
An escape ends play early once nobody living is left inside.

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

Win by running out the hunt clock or by keeping everyone from escaping.
When the last haunted player dies or leaves without anyone getting out, you
win immediately.

If you die or escape, you watch. A lost soul on the haunted side can look
straight down for one second to knock and flicker a candle. Look up before
trying again. Late arrivals watch too. The results list who got out and who
found keys. The host handles the return to the lobby.

## Settings

The seed chooses the layout and the bot route. **Light → As on the map** is
the default here. Soul lanterns stay on even when the ghost puts out candles.
**Always bright** keeps Arena rooms bright as the blocks change.
Studio shows the range of
each number. Cooldowns in the tables above are in seconds. Change them with
`runner_cooldown`, `shade_cooldown`, `medium_cooldown`, `locksmith_cooldown`,
`medic_cooldown`, `trapper_cooldown`, `shriek_cooldown`, `sight_cooldown`,
`frenzy_cooldown` and `step_cooldown`.

| How long | Defaults and meaning |
| --- | --- |
| `hide_seconds`, `hunt_minutes`, `escape_seconds`, `end_seconds` | Hide for 45 s, hunt for 6 min, escape for 120 s, show results for 10 s. Allow at least 4 s for the last catch and the winner. |
| `choice_seconds`, `open_seconds`, `reconnect_seconds`, `knock_seconds` | 15 to choose a gift, 3 to turn a key, 30 to reclaim a seat, 20 between knocks. |
| `shade_seconds`, `medium_seconds`, `locksmith_seconds` | Hiding, sensing and the trail last 5 s each. |
| `trap_seconds`, `shriek_seconds`, `sight_seconds`, `frenzy_seconds` | Slowdown, wisp effects and glow last 3 s each. Frenzy lasts 6 s. |
| `unseen_seconds`, `silence_seconds`, `candle_delay_seconds` | After 30 s unseen a ghost's approach can hush the house for 2 s. Candles relight 4 s after it leaves. |
| `whisper_min_seconds`, `whisper_max_seconds` | After the opening whisper, recurring noises start 40–90 s apart and get more frequent. |
| `heartbeat_fast_ticks`, `heartbeat_slow_ticks` | 8 ticks between close beats, 30 at the edge. There are 20 ticks per second. |

| How many | Defaults and meaning |
| --- | --- |
| `players`, `ghosts` | Up to 16 players. 0 draws one ghost per started eight players. Choose 1–3 to fix the count, capped at half the players. |
| `colours`, `quota` | Use the first 2–4 colours of red, blue, yellow and green. Default 4 colours and 80% of keys. |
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

## For game makers

Run `atoll game new manor --template ghost-house` to get an editable copy.
Follow the [round and winner rules](../../crates/atoll-game-sdk/examples/ghost-house/rules.rs),
[private powers](../../crates/atoll-game-sdk/examples/ghost-house/abilities.rs)
and [haunting](../../crates/atoll-game-sdk/examples/ghost-house/haunting.rs).
The [asset table](../../crates/atoll-game-sdk/examples/ghost-house/assets.rs)
pairs release keys with vanilla items and sounds. See the
[look folder](../../crates/atoll-game-sdk/examples/ghost-house/look/README.md)
for the models, title HUD and sounds. The
[bot suite](../../crates/atoll-ops/src/games/template/ghost/bots.rs) walks
the generated map. Both outcomes replay in simulation. The escape also runs
on a server. If you move walls or markers, update the route in `game.json`.

Ghost selection favours players who waited longer in this match. The guest
matches returning players by name, so use trusted admission with unique
names. It checks the key at the start of a turn and tracks aim and movement.
It cannot see a button release or a silent slot change. On reconnect, every
bow draw counts against your arrows, even a cancelled one. Sight checks sample
players in turn, and silence predicts an approach. The bot arena tests the
game with vanilla gear. Use two clients on the published release to check
the picture at different UI scales and the ghost's head model in motion.
