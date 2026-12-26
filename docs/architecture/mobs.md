# Custom mobs

A custom mob ([CT-046](../requirements/content.md)) is one definition in a
release (`atoll.mob`) that stands on an animated model (`atoll.rig`). The
[guide](../guide/publish-content.md#publish-a-custom-mob) shows how staff bring
one to a server. This page describes what runs there.

## From the draft to the server

- **References.** Kraken records the rig of a mob and the items it drops as
  dependencies. An entry that refers to another type in their place is refused
  as soon as it is created. A release without them is refused at review.
- **Pack.** The compiler bakes the rig into the resource pack. It refuses a
  hitbox on a bone and an animation with a clip that the model does not have,
  and names a clip in the model that servers cannot play, for example one with
  Bézier keyframes.
- **Registry.** The private registry of the pack holds the definitions, the
  baked graph, the clips and the bone names. The node stages it next to the
  release, so servers never read the `.bbmodel` file.
- **Server.** The [loader](../../crates/atoll-server/src/mobs.rs) installs the
  mobs before the server accepts players.

A network whose stored `atoll.mob` schema is older than this version keeps it.
Its mobs work, but the later fields (`damage`, `body`, `animations`,
`hurt_cooldown_ticks`, `range` and `max_alive`) stay at their defaults there.

## One authoritative record

The [mob runtime](../../crates/atoll-pumpkin/src/mobs.rs) holds one record per
mob: identity, position, home, health and goals. Two other parts serve it.

- The [actor runtime](actor-runtime.md) draws the rig and owns the hitboxes.
- A detached engine body collides, climbs steps, jumps one block and finds
  paths. It uses the engine's own code, but it is never added to the world. The
  engine therefore neither sends it to clients nor runs its AI or saves it, and
  mobs also work in profiles without engine AI, such as the lobby.

Each tick handles the accepted clicks first, then goals and movement, then
natural spawning. A mob without a player within 64 blocks stands still. It
costs one distance per player and tick, and its animation clock runs on. A
server runs at most 512 mobs.

## Hits and damage

One click gives this damage:

1. The attack damage of the player with the held item.
2. Times the attack charge, as for vanilla mobs. A click right after another
   one does a fifth.
3. Times `damage` of the hitbox. The default is 1, a weak spot has more, and 0
   makes it armor.

A block between the player's eye and the point that the click hits protects the
mob, as for an ordinary one. Such a click does nothing.

All hitboxes take from the same health. After a hit, `hurt_cooldown_ticks`
(10 by default) protects the mob as in vanilla: a hit that is not stronger has
no effect, and a stronger one adds only the difference. The cooldown is for the
whole mob, so two players do not add up within it. Set it to 0 to let every
hit count.

**Two clicks in one tick.** The actor runtime accepts one attack per player,
mob and tick. A click that waited a tick for its view can therefore take the
place of the player's next click. This costs nothing in practice: the second
click has almost no charge, and the hurt cooldown would absorb it. For the same
reason the hit box can be the one the player aimed at up to one tick earlier.
Damage uses the box that the hit names and does not try to guess a later one.

A mob leaves the server with its death. A second last hit in the same tick
finds nothing, so there is one death and one set of drops. Each entry of
`drops` rolls once. The items must be in the same release.

## Goals

Goals run in the order of the list. A goal takes the legs, the look or both,
and the next one gets what is left.

| Goal | Takes | Behavior |
| --- | --- | --- |
| `melee` | Legs and look | Walks to the nearest visible player within `range` and strikes within `reach`, at most every `cooldown_ticks`. Both are distances between the two bodies |
| `look_at_player` | Look | Turns to the nearest visible player within `range` |
| `wander` | Legs and look while it walks | Rests 2 to 8 seconds, then walks to a random place within `radius` of its home |

Players in creative or spectator mode are ignored. A mob looks for the nearest
visible player every fourth tick and keeps that target in between. It does not
walk to a place outside the world border.

A strike is ordinary mob damage with the mob as the attacker. Armor and
knockback count, and so does the difficulty: no damage on peaceful, less on
easy and half more on hard. The mob plays
`animations.walk` while it moves and `animations.idle` otherwise. Without a
`walk` clip it plays `idle` while it moves too.

## Spawn rules

Natural spawning needs the `natural-spawning` capability of the
[distro](distros.md), which survival and dev have. Once a second the runtime
picks a random player and a place 12 to 32 blocks away, with ground at about
the player's height. Every rule is checked for that place, and one of those
that fit is drawn by `weight`.

A rule that places nothing has a reason. The log shows it as `No mob spawned by
rule` with the mob, the number of the rule and one of these reasons:

- Natural spawning is off in this server profile.
- The game rule `spawn_mobs` is off.
- No player is online.
- No loaded ground with room above it, or the body does not fit.
- The place is outside the world border.
- A player is within 12 blocks.
- The biome there is another one, or the light is outside `min_light` to
  `max_light`. The log names what it found.
- `max_alive` mobs of this kind are alive (4 by default), or the server has 64
  natural mobs.
- The server could not place the mob, for example because it runs 512 already.
- Another rule was drawn for this place. This one is only counted, not logged.

The log gets a line when the kind of reason changes, at most once a minute per
rule. `Mobs::spawn_rules` has the last reason and the counts for tools. A
natural mob disappears when the nearest player in the world is more than 128
blocks away. While nobody is online it stays. The difficulty does not stop
these rules.

## Saving

Mobs are saved in `atoll-mobs.json` inside the world directory, with every
checkpoint and at shutdown. They return with the same identity, health and
home. The engine does not know them, so there is no second copy. A mob whose
kind the new release lacks stays in the file, up to 512 of them, and returns
with a release that has it. That also holds for a release without any mob.
A natural mob of such a kind is dropped, because
its rules place new ones. A damaged file stops the start instead of being overwritten. A read-only
map saves nothing.

## Operations

| Operation | Input besides the instance | Effect |
| --- | --- | --- |
| `mob.spawn` | `release`, `mob`, `position`, optional `yaw` | Places a mob with full health. Its home is that place |
| `mob.clear` | Optional `mob` | Removes all mobs or those of one kind for good, without drops. That includes saved mobs of kinds that the release lacks |

The plan of `mob.clear` shows how many mobs the server last reported, in the
world and saved. That number is only shown: the plan stays valid when it
changes before the approval, and removes the mobs that are there then. The
instance, its generation and the kind are fixed. The operation counts as destructive, so its
approval also needs `ops.production`.

Both need `instance.console` and use the queue of the
[actor operations](actor-runtime.md#testing-a-released-actor). A receipt means
queued. The instance log has the result.

## Limits

A definition outside these limits is refused with the name of the field.

| Field | Limit |
| --- | --- |
| `stats.max_health` | Above 0, up to 1024 |
| `stats.attack_damage` | 0 to 1024 |
| `hitboxes` | 64, each up to 16 blocks long on every side |
| `goals` | 8 |
| `radius` of `wander`, `range` of `look_at_player` and `melee` | Above 0, up to 64 blocks |
| `reach` of `melee` | Above 0, up to 16 blocks |
| `drops` | 16, and at most 64 stacks per death |
| `spawn_rules` | 16, each with `max_alive` from 1 to 64 |

- Only melee hits by players hurt a mob. Arrows, explosions, fire, lava, water
  and falls do not. The mob takes no knockback. There are no critical hits,
  damage enchantments have no effect, and the weapon does not wear.
- Mobs do not swim. They sink and walk on the ground below.
- Mobs do not collide with players or with each other.
- They live in the default world only. A mob that falls out of it is removed
  without drops.
- The rig turns as a whole. There is no separate head movement.
