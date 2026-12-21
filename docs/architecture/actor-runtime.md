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
No vendor patch is needed.

- **Pairing:** a viewer pairs when it is a Java session in the play state,
  holds the actor's chunk, matches the audience, stands within `range` and, for
  pack-dependent actors, has applied the actor's release. The first packets
  are the spawn and the complete metadata with a zero interpolation window.
- **Updates:** the planner diffs the composed pose per viewer cadence and sends
  only changed transforms. Updates resend the start delta and set the duration
  to the cadence, so the client interpolates between targets. Jumps snap.
- **Unpairing:** leaving the range, the audience or readiness removes all of
  the actor's displays for that viewer. Removal clears every pairing. A
  departed or reconfiguring connection is skipped and starts over on return.
- **Batching:** each change is encoded once per batch and shared by its
  viewers. Each viewer receives at most one bundle per tick, removals first,
  split at the client's 4,096-packet bundle limit.

## Animation

Each actor owns a clock over the shared `Machine` and `Player`, the code Studio
previews use. The default graph has one override layer: a synthetic bind-pose
state, one state per clip and a trigger per clip. `play` and `stop` are
any-state transitions with the spawn's blend time, and they interrupt each
other. Clip loop modes, easing and markers come from the spawn request. Inputs
apply at the next tick boundary.

While no session is within range the clock still advances and fires markers,
but skips pose sampling. Markers reach subscribers after the tick's packets
are queued, outside the runtime lock, in actor order and then travel order.
Every crossing is delivered once. Payloads stay inert references: subscribers
such as custom mobs (step 46) and the game host (step 91) authorize and play
sounds, particles or scripts themselves.

## Counters

The tick registry exports gauges for live actors (`atoll_actors`), visible
bones (`atoll_actor_bones`) and paired displays (`atoll_actor_displays`), and
counters for spawned actors, display spawns, updates, removals, packets,
bundles and events (`atoll_actor_*_total`). `Actors::stats` returns the same
values to tests and tools. The [bot test](../../crates/atoll-testkit/tests/actors.rs)
asserts the behaviour through these counters and the decoded packets, without
timing checks.

## Limits

- Actors live in the instance's default world and do not move after spawning.
- Party audiences are rejected until the engine has party membership.
- A client that clears entities on respawn in the same world keeps an empty
  pairing until it leaves and re-enters the range.
- Registry operations for spawning and playing actors on a running instance
  are not built yet. They need the release's rig and clips resolved on the
  instance and the durable relay that `instance.console.send` uses.
