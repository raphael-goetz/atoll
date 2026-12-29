# Rig playback and display planning

Rig playback lives in the [`atoll_model::rig` module](../../crates/atoll-model/src/rig/mod.rs).
It implements the engine-independent parts of [CT-040, CT-041, CT-043, CT-044 and CT-048](../requirements/content.md#models-animation-and-actors)
and the adapter contract for [RT-020](../requirements/runtime.md#tick-policy-and-content-hooks).

## Prepare once per revision

- On the server, pass a `RuntimeRig` from the pack manifest to `Rig::new`. Share the resulting `Arc<Rig>` across actor instances. The [pack compiler](../../crates/atoll-pack/src/compiler/rigs.rs) assigns the item selectors.
- In Studio, `Rig::from_baked` accepts the [baker's output](../../crates/atoll-model/src/bake.rs) and a selector resolver. Only visible parts need selectors. Both paths use the same validated graph.
- Build a `Sampler` for each imported `AnimationClip` and easing choice. The manifest contains the graph. Supply clips from the same model revision separately. Prepare these objects outside simulation ticks.

## Evaluate a pose

`Rig::pose` accepts an actor transform in blocks. Use `Motion::Rest` for the bind pose, `Motion::Clip` for clip-local seconds, or `Motion::Local` for an array of offsets in manifest order. For layered playback, pass [`Frame::motion()`](animation-runtime.md) to the same API. It supplies `Motion::Animated` with local offsets and a discontinuity mask for the planner.

The [sampler](../../crates/atoll-model/src/rig/sample.rs) keeps signed Euler turns until the last step. The left key picks step, linear or uniform Catmull–Rom interpolation. Easing remaps the segment parameter before evaluation. A two-point key has distinct incoming and outgoing values. Sampling exactly at the key returns the outgoing value. Spline tangents stop at jumps. Unsupported Bézier, global rotation and quaternion tracks fail validation with clip and bone context.

For column vectors the composition is

```text
world = parent × T((pivot + position) / 16) × R(rest) × R(animation) × S(animation)
R     = Rz × Ry × Rx
```

Roots inherit the actor transform. `Pose::worlds` returns every matrix in double precision, including empty parents and split cube children. `Pose::displays` applies bake compensation to each display alone. It keeps the actor's world position as a double-precision entity anchor and decomposes the relative matrix into translation, left XYZW quaternion, signed scale and right XYZW quaternion. The [two rotations](../../crates/atoll-model/src/rig/math.rs) preserve shear from rotating beneath a nonuniform scale. Equivalent decompositions may differ near a repeated or zero scale.

## Plan a server tick

1. Maintain one [`ViewerIndex`](../../crates/atoll-model/src/rig/viewers.rs) from authenticated session, party, position and world updates. Use fresh handles for new connections, world incarnations and actor generations. Remove disconnected sessions.
2. Update the instance's transform, audience and options. Call [`RigInstance::plan_for`](../../crates/atoll-model/src/rig/tracking.rs) once per tick with the host's pairing, chunk and applied-pack readiness predicate. The shorter `plan` assumes the index is already eligible. Audience membership, world and distance are always checked.
3. Consume `TickPlan::hitboxes` for `Relevance::Hitboxes`. These matrices are current even on a tick with no visible work. A cosmetic actor with no due viewers skips pose evaluation. Gameplay collision and authorization belong to the callers of the [actor runtime](../architecture/actor-runtime.md).
4. Apply each plan in order. A batch groups sessions with a common prior sample and interpolation interval. All eligible sessions share one current snapshot. A new pairing receives a complete, immediate pose. Subsequent diffs compare only against that session's last target. Each changed display carries its new target and interpolation window. Resend the start delta even when it stays zero. Transformation interpolation and anchor teleport interpolation are separate settings in [the pinned display implementation](../../vendor/pumpkin/crates/pumpkin-core/src/entity/decoration/display.rs).
5. Unpair on loss of readiness, audience or range. Call `clear` before replacing a rig, reloading a world or despawning. For an unexpected engine-side child loss, call `unpair` on the affected session to release siblings and request a full pose next tick. Retain a failed plan for retry, including removals for sessions already dropped from the planner. Recheck session eligibility before delivery.

Default server policy updates every tick through 16 blocks and at most four ticks apart through 64 blocks. Both radii are inclusive. Client view range and brightness are independent metadata. The planner accounts for actor rotation and signed local motion since each viewer's last sample. It shortens intervals during turns and snaps changed descendants at a step or two-sided jump. A rewind or clip switch also resets interpolation.

The host must sample often enough to resolve motion. For continuous turns, keep the total rotation along a chain to at most 90° per input tick. A single target quaternion cannot encode a full revolution between two calls. The clip speed bound sums rates across bones, so it can schedule extra updates on independent branches.

The [adapter contract](../../crates/atoll-model/src/rig/adapter.rs) scopes each operation to one connection and distinguishes transient actor children from persistent displays. The engine is responsible for stack construction and storage, packet encoding, actual pairing and rechecking session eligibility. Never broadcast private metadata to other viewers. Interaction callbacks are untrusted inputs. `MemoryAdapter` records client targets and lifecycle events for tests.

## Reproduce the checks

Run these commands from the workspace root with the usual shared Cargo target directory.

```sh
cargo test -p atoll-model
cargo build -p atoll-model --target wasm32-unknown-unknown
cargo xtask wasm-traces
cargo bench -p atoll-model --bench rig
```

`cargo xtask wasm-traces` builds the golden traces of this page and of the [animation runtime](animation-runtime.md) for the browser target and runs them in Node. It installs the `wasm-bindgen` CLI of `Cargo.lock` if it is missing. CI does not run it yet, so run it by hand before a change to the sampler is merged.

The [golden trace](../../crates/atoll-model/tests/rig_trace.rs) asserts hand-computed poses and hashes the little-endian bytes of 28 samples, world matrices and client transforms. An assertion failure traps in WASM.

The [benchmark](../../crates/atoll-model/benches/rig.rs) drives 100 actors with 12 displayed bones at 20 simulated ticks per second. A continuously rotating root moves every display. The same 50 simulated viewers see all actors. After 100 warmup ticks it measures 1,000 ticks for each distribution. It counts intended per-viewer changes without serializing packets, running an engine or connecting bots. The [benchmark with 100 figures on a server](../architecture/benchmarks.md#100-figures) measures the full content time: a p95 of 11.5 ms, above the target of 5 ms.

One local run on macOS arm64 with Rust 1.100.1, the workspace bench profile and a shared development machine gave the following wall times. Repeat on the deployment hardware before choosing a budget.

| Viewers | Mean ms/tick | p50 | p95 | p99 | Mean per-viewer changes summed per tick |
| --- | ---: | ---: | ---: | ---: | ---: |
| 50 near | 0.566 | 0.502 | 1.276 | 1.706 | 60,000 |
| 25 near and 25 distant | 0.492 | 0.475 | 0.570 | 0.585 | 37,500 |
