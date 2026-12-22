# Animation playback

[Step 44](../ROADMAP.md) part A runs in [`atoll_model::animation`](../../crates/atoll-model/src/animation.rs). It covers [CT-039, CT-041, CT-042, the pose input for CT-043, CT-048 and CT-049](../requirements/content.md#models-animation-and-actors). Studio and the server call the same Rust code. The host supplies elapsed time, inputs and controller targets. Game-event subscriptions and effect dispatch belong to part B.

## Prepare a revision

1. Import the model and build the [step 43 rig](rig-runtime.md) from the matching bake or pack manifest. Keep the rig and source animations alive for the lifetime of the machine. On import failure, `ImportError::describe(source_bytes)` adds object names to editor diagnostics. Use the plain error for logs.
2. Wrap each imported `AnimationClip` with `Clip::from` or specify easing and a list of `TimedEvent` annotations. The [clip binding](../../crates/atoll-model/src/animation/clips.rs) keeps the import format unchanged. Sound, particle and script markers carry namespaced `Key` values. Raw Blockbench effect scripts, expressions and external file paths cannot become executable markers.
3. Declare parameters and layers, then call [`Machine::new`](../../crates/atoll-model/src/animation/machine.rs) outside the tick. It validates even unused clips, targets, thresholds, mask UUIDs, state references and parameter types. Transitions may revisit states. Bone cycles, duplicate clip names and ambiguous thresholds fail validation. A layer mask names exact UUIDs. An unlisted child still inherits the parent's transform when the rig composes the hierarchy.

## Drive one clock

The [worked trace](../../crates/atoll-model/tests/animation_trace.rs) builds a layered player from a synthetic Blockbench model. Use `machine.player()` for a scrubbable preview or `machine.actor()` for forward-only simulation. Both start paused at zero.

- Call `set(name, value)` for a batch of inputs at the current cursor. Floats and booleans persist. A trigger pulses once across all layers. `advance(delta)` processes pending inputs and moves only when playing. Use `play()` and `pause()` for transport controls.
- `scrub(absolute_time)` seeks even while paused. Preview history records parameter changes and transition snapshots, so seeking through an interruption reconstructs the earlier mix. Editing after a rewind replaces future inputs. Supply the intended controller targets for the sampled time. Live actors retain only current playback state.
- Read `frame.events` once. For Studio, pass `frame.motion()` to `Rig::pose`. For the server, pass it once to `RigInstance::plan_for`. The [existing planner](../../crates/atoll-model/src/rig/tracking.rs) shares snapshots, diffs each viewer's baseline, adjusts distant updates and snaps descendants at jumps. Keep pass-through of the jump mask by using `motion()`. The local buffers are reused on the next evaluation.
- When a cosmetic actor is unpaired, `advance_events` can advance clocks without preparing its output pose or running controllers. Continue to request full evaluations for gameplay and whenever the planner needs a sample. The host remains responsible for readiness, audience checks, removals and delivery. Preview markers are data and confer no permission to invoke scripts or send effects.

## Timing and blending rules

The clock rounds imported lengths, delays and markers to the nearest nanosecond. Use `Duration` for all input times. The [sampler](../../crates/atoll-model/src/rig/sample.rs) evaluates local seconds with the chosen easing and step, linear or Catmull–Rom keys. Start delay contributes nothing. Once releases at the terminal instant, hold keeps the final pose and loop repeats after the final pose has held for the loop delay. A repeating period must be positive.

A 1D tree clamps the float parameter to the outer points and mixes adjacent clips on a shared elapsed clock. Exact thresholds select a single clip. [Blending](../../crates/atoll-model/src/animation/blend.rs) preserves signed Euler turns. Only keyed channels replace lower-layer motion. Additive layers add position, Euler angles and scale deltas measured from one. The source override flag forces replacement on an additive layer. Clip and layer weights are in 0..=1.

On a batch or a scheduled deadline, each affected layer takes at most one matching edge. All conditions must pass. Any-state edges compete with state-specific edges by descending priority, then declaration order. `After` schedules a positive elapsed-time threshold even inside a large advance. The running edge controls interruption. Blocked pulses expire and persistent guards are reconsidered when the fade ends. The outgoing clock keeps advancing at its pre-transition blend weights. An interruption freezes the exact current mixture as the next fade's source and retires both prior clocks.

## Marker crossings

[Timeline evaluation](../../crates/atoll-model/src/animation/timeline.rs) includes the destination and excludes the origin, forward or backward. The first evaluation also enters zero. Repeating a seek emits nothing. Each active blend child contributes its own markers. During a fade the incoming clock owns its entry marker and the outgoing clock contributes until just before its weight reaches zero. Frozen poses have no clock.

Forward results are sorted by absolute time. At a shared boundary the old segment finishes before the new entry. Within a segment ties follow layer order, outgoing before incoming, ascending blend points and then author order. A loop's terminal marker precedes the next zero. Reverse travel reverses the order including ties. One evaluation accepts up to 65,536 crossings and 4,096 newly scheduled transition times. Larger steps return `AnimationError::StepLimit` without consuming inputs or advancing the cursor. Subdivide long intervals for replay.

## Procedural corrections

Resolve indices with `Rig::bone_index` and check definitions with `Controller::validate` before activation. Set `player.controllers` in priority order and `player.budget` in driven joints. The [solver](../../crates/atoll-model/src/animation/controllers.rs) runs after all layers, with a default budget of zero. Look-at costs one joint and aims local +Z with yaw and pitch limits relative to the animated pose. Two-bone IK costs two joints, uses three consecutive pivots, a pole and a maximum bend angle. Targets and poles are actor-relative points in blocks.

Unreachable targets clamp to the legal reach. The chain root requires equal scale magnitudes. Singular frames or degenerate links preserve the input pose. The first controller that cannot fit and all following controllers are skipped. Inspect `frame.controllers` for counts and budget spent. This budget is deterministic across targets and independent of wall-clock load.

## Reproduce the checks

Run from the workspace root with the usual shared Cargo target directory.

```sh
cargo test -p atoll-model
cargo test -p atoll-model --target wasm32-unknown-unknown --test animation_trace --no-run
cargo bench -p atoll-model --bench animation
```

Set `TRACE_WASM` to the executable printed by the second command. Run the matching wasm-bindgen CLI and execute its generated loader.

```sh
trace_dir=$(mktemp -d)
wasm-bindgen --target nodejs --out-dir "$trace_dir" --out-name animation_trace "$TRACE_WASM"
node "$trace_dir/animation_trace.js"
```

Both targets assert the same BLAKE3 digest over little-endian local channels, world matrices and ordered event times, types and IDs. A mismatch traps in WASM. [Golden tests](../../crates/atoll-model/tests/all/animation.rs) independently check numeric poses, marker sequences, skips, interruptions, rewinds and distant updates.

The [benchmark](../../crates/atoll-model/benches/animation.rs) advances 100 staggered actors with 12 bones each at 20 simulated Hz. Each actor has two looping Catmull–Rom layers, a five-bone additive mask and one two-bone IK solve. It checks all 100 solves each tick and includes world composition. Viewer planning, packets and engine work are outside this measurement.

One optimized run on a shared macOS arm64 host with Rust 1.100.1, 100 warmup ticks and 1,000 measured ticks gave the following times for all 100 actors together. Recheck on deployment hardware before choosing a budget.

| Mean ms/tick | p50 | p95 | p99 |
| ---: | ---: | ---: | ---: |
| 0.587 | 0.530 | 0.896 | 1.152 |
