# Actor runtime

Steps 43B and 44B run released rigs on a live instance. The pure planner and
animation graph from part A ([rig runtime](../development/rig-runtime.md),
[animation runtime](../development/animation-runtime.md)) decide what each
viewer needs. The [engine adapter](../../crates/atoll-pumpkin/src/actors.rs)
only collects viewers, steps every actor once per tick and encodes the plan.
The boundaries follow [CT-043, CT-044 and CT-048](../requirements/content.md)
and the entity visuals rule in [ADR 0002](../adr/0002-pumpkin-integration.md).

## Displays

An actor is server state, never an engine entity. Each visible bone is one
client-side item display whose stack carries the bone's `minecraft:item_model`
from the pack manifest. IDs come from the engine's entity counter
(`Entity::reserve_ids`), so they never collide with world entities, and every
viewer sees the same IDs. Nothing is saved with the world and Pumpkin's tracker
never sees the displays, so a private audience cannot leak through broadcasts.
Displays need no vendor patch.

- **Pairing** requires a loaded Java session in the play state that holds the
  actor's chunk, matches the audience and stands within `range`. A released
  actor also requires a usable base pack for its release on that connection.
  An active release with a declined optional base does not qualify. The first
  packets are the spawn and complete metadata with a zero interpolation window.
- **Updates** follow the planner's per-viewer cadence. The planner sends
  only changed transforms. Updates resend the start delta and set the duration
  to the cadence, so the client interpolates between targets. Jumps snap.
- **Unpairing** on loss of range, audience or readiness removes all of
  the actor's displays for that viewer. Removal clears every pairing. A
  departed or reconfiguring connection is skipped and starts over on return.
- **Batching** encodes each change once and shares it across the batch's
  viewers. The queue sends removals first, then spawns and updates. It splits
  at 4,096 packets per bundle and omits delimiters for a single packet.

## Hitboxes

An actor can carry up to 64 boxes ([RT-020](../requirements/runtime.md),
[CT-045](../requirements/content.md)). A mob's hitbox may name a `bone`. The
corners are then relative to that bone's pivot, and the box moves, turns and
scales with it. Without a bone the box stays at the actor's origin. The pack
compiler refuses a build whose hitbox names a bone the rig lacks or has twice.

- **Children:** each box is one client-side interaction entity with an ID from
  the same counter. It is paired and removed together with the displays and is
  never saved. Interaction entities are upright with a square base, so the
  client's box encloses the exact one.
- **Box moves:** a changed volume (by more than 1/64 block) costs one position
  packet per box and viewer, and a second one if its size changed. A viewer
  gets it on the same tick only when close enough to click soon: within the
  reach attribute, `REACH_MARGIN` and `APPROACH` (5.5 blocks, the way a
  sprint-flying player covers during the pose history) of the actor's boxes.
  Every other viewer gets the latest volume every `far_ticks` ticks (4 by
  default), and at once on coming close. The
  [bot test](../../crates/atoll-testkit/tests/all/hitboxes.rs) measured one actor
  with 8 moving boxes over 40 ticks: 320 position packets for a close viewer
  (8 per tick) and 80 for a distant one (2 per tick). Turning boxes change their
  size too: 640 packets for the close viewer, 128 to 160 for the distant one,
  whose samples can fall on equal poses of a swing. By the first two numbers, 10
  close and 90 distant viewers cost 260 position packets per tick instead of 800.
  The hit check always uses the exact boxes of every tick.
- **Clicks:** the engine reports attacks and interactions on IDs outside the
  world (vendor patch P092). The ID only selects an actor. At the next tick
  boundary the [validator](../../crates/atoll-model/src/rig/hitbox.rs) checks
  the actor generation, the pairing, the world, the player's view ray against
  the exact boxes, the reach and the actor's optional permission node. It never
  reads the hit position the client claims.
- **Tolerances:** the reach is the player's attribute plus `REACH_MARGIN` (one
  block). The ray is tested against the last `POSE_HISTORY` (five) poses, with
  the player's current view first and the view at the click second. The client
  sends the view it clicked with after the click, so a click that met no box
  within reach is judged once more at the next boundary with the view of that
  tick. Any other result is final. The box a hit names can therefore come from
  the view one tick earlier, see [mobs](mobs.md#hits-and-damage). At most eight clicks per player wait at a time.
- **Result:** `Actors::subscribe_hitboxes` receives one event per accepted
  click, for the box the ray meets first. A player causes at most one attack
  and one use per actor and tick. Attack events carry no damage amount. Attack
  charge, hurt cooldown, health, death and drops belong to
  [custom mobs](mobs.md).
- **Moving:** `Actors::place` moves and turns an actor from the next tick on.
  From then on each display update carries the anchor in a position packet, with
  the same interpolation time as the pose, so both arrive together.

## Animation

Each actor owns a clock over the shared `Machine` and `Player`, the code Studio
previews use. Spawning prepares the graph and validates all annotations
before the first tick. Its override layer has a synthetic bind-pose state,
one state per clip and a trigger per clip. `play` and `stop` are
any-state transitions with the spawn's blend time, and they interrupt each
other. Clip loop modes, easing and markers come from the spawn request.
Only the last destination requested before each tick boundary takes effect.

While no viewer qualifies the clock still advances and fires markers,
but skips pose sampling. Markers reach subscribers after the tick's packets
are queued, outside the runtime lock, in actor order and then travel order.
Every crossing is delivered once. Payloads stay inert references. Subscribers
such as custom mobs (step 46) and the game host (step 91) authorize and play
sounds, particles or scripts themselves.

## Counters

The tick registry exports gauges for live actors (`atoll_actors`), visible
bones (`atoll_actor_bones`) and paired displays (`atoll_actor_displays`), and
counters for spawned actors, display spawns, updates, removals, packets,
bundles, events, ticks with actors, hitbox poses, hitbox spawns,
removals and updates, accepted hits, refused clicks and clicks kept for a second boundary (`atoll_actor_*_total`). `Actors::stats` returns the same
values to tests and tools. The [bot test](../../crates/atoll-testkit/tests/all/actors.rs)
asserts the behaviour through these counters and the decoded packets, without
timing checks. A [proxy test](../../crates/atoll-testkit/tests/all/proxy/packs.rs)
checks two sessions on the same release with different base pack outcomes.

## Testing a released actor

The [registry](../../crates/atoll-ops/src/actors.rs) exposes four writes under
the `instance.console` grant. Each takes the `network_id`, `group_id`,
`instance_id` and `generation` of a supervised server plus a caller-selected
`actor` number (an unsigned 32-bit integer local to that generation).

| Operation | Additional input | Effect on delivery |
| --- | --- | --- |
| `actor.spawn` | `release`, `rig` content ID, `position` as [X, Y, Z] in blocks | Place the rig at rest under an unused number |
| `actor.play` | `clip` as an exact imported name | Fade to that clip |
| `actor.stop` | None | Return to the bind pose |
| `actor.remove` | None | Despawn the displays and free the number |

Dry-run and plan leave the queue untouched. Apply rechecks the approved change
and commits it, the audit entry and receipt together. Spawn pins the private
registry digest from the published Java pack in the operator's scope. All four
share the [console queue](../../crates/atoll-control/src/access.rs) with other
operator commands. Its limits are five lines per ten seconds per instance,
256 bytes per encoded line and a delivery lifetime of 60 seconds. A receipt
confirms queueing. Check the instance log for runtime rejection, such as a
duplicate number, missing clip or incompatible release.

The [server](../../crates/atoll-server/src/actors.rs) consumes the reserved
`atoll:actor` lines before the game command dispatcher. It checks the assigned
release and the digest of the private registry, which the node stages next to
the release or the view holds as its `registry` artifact. That registry has
the baked graph, the clips and the bone names, so the server never reads the
`.bbmodel` file.
The proxy must offer the matching base pack for clients to see these actors.

## Limits

- `actor.spawn` and mobs use the instance's default world. The furniture of a
  map is also shown in every match world.
- Hits do not check for blocks or other actors between the player and the box.
- A rig without a visible bone has viewers only for its hitboxes, and every
  client gets them, with or without the pack.
- `actor.spawn` places rigs only, without hitboxes. `mob.spawn` places
  [mobs](mobs.md).
- Party audiences are rejected until the engine has party membership.
- Actors use the engine's client-loaded and chunk readiness checks. A viewer
  that loses readiness for a tick receives a fresh pose on return.
- A process restart discards every actor. A command addressed to an older
  generation cannot affect an actor in the replacement process.
