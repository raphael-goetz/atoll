# Map review and delivery

A branch is editable. A submission identifies a single immutable manifest.
A publication keeps the manifest, its validation inputs and its approvals.
A channel chooses a publication for a future allocation. An instance keeps
the concrete revision it received when its generation was reserved.

The [map domain](../../crates/atoll-world/src/release.rs) stages changes on a
read snapshot. The [operation handlers](../../crates/atoll-ops/src/maps/releases.rs)
use the [shared plan and apply contract](operations.md). Every write rechecks
the project grant, world policy version, catalog, release index and collection
fence before committing alongside audit, receipt and outbox. Expensive world
checks run on the blocking worker outside the registry writer. Retry an
uncertain apply with the same scoped request ID and plan.

## Author and submit

Use the [metadata editor contract](map-metadata.md) to read a branch, check
unsaved changes and save a new revision. The map project is always the
authenticated scope. Permissions on the world and applicable protected
regions narrow project grants. Each operation's exact schema is available
in [OpenAPI](../api/openapi.json).

1. An administrator with `maps.release` sets `map.release.configure` with
   `map`, `profile` and the previous profile digest in `expected`. Omit
   `expected` for the first configuration. Supply staged binary digests,
   the target inventory, game rules, suite version and seed. The profile
   digest covers the complete typed input. Changing the profile clears
   unpublished evidence and approvals, including on an eventual revert.
2. When content changes, use `map.dependencies.update` with the map, branch,
   current revision, configured profile digest and the required subset of
   runtime capabilities. This pins the configured pack and registry in a
   child manifest. A builder needs `maps.write` and edit rights across the
   world. Edits to metadata and dependencies leave the original objects intact.
3. Call `map.candidate.submit` with `map`, `branch` and `revision`. Only the
   current head can be submitted. Keep the response's `key`, containing
   `map`, `candidate` and `revision`. The branch can advance independently.
   Submitting again replaces the branch's active round and clears all votes.
4. Send that key as the input of `map.candidate.validate`. Both submission
   and validation require `maps.write` and edit rights on the entire revision.
   The service issues a passing report only after the actual objects, terrain,
   placements and runtime pins pass. Failures return a field or coordinate in
   `details.path`. No client can submit a fabricated passing report.

A vanilla profile uses the [pinned Java version](../adr/0003-minecraft-versions.md).
Here the runtime placeholder represents a staged BLAKE3 object address.

```json
{
  "runtime_digest": "<runtime digest>",
  "game": null,
  "suite_version": "map-release-v2",
  "seed": 0,
  "target": {
    "game_version": "26.4.1",
    "data_version": 5141,
    "dependencies": { "pack": null, "registry": null, "capabilities": [] },
    "placements": {},
    "required": [["minecraft:overworld", 0, 0]]
  },
  "rules": { "required_purposes": ["spectator"] }
}
```

For new drafts and releases, update older profiles to `map-release-v2`
with `map.release.configure`. This clears pending reports and approvals.
Published v1 releases still use their stored profiles.

The standard checks require 1 to 128 spawns in the overworld, including
spectator positions. The block at each spawn's feet must be between
Y −63 and 318 inclusive. Managed servers also enforce these limits when
loading older releases.

Required chunks are dimension, chunk X and chunk Z triples. The validator
also checks the entire footprint of each spawn, including neighboring chunks.
The [game contract](../../crates/atoll-world/src/validation.rs) can require
exact team capacities, spawn ownership, roles, objective kinds and typed
fields. A player start needs a distinct block, a supported solid floor and
explicit air clearance. The conservative surface list excludes partial,
unknown and hazardous blocks until engine collision data is available.
Floor names must exist in the pinned engine's block list, including names
in accepted families such as planks and wool.
Generator-only worlds need a materialized save before review.

## Review and publish

- `map.release.list` takes `map` and returns the profile, current rounds,
  retained release IDs and channels. Use `map.candidate.get` with the exact
  key for Studio. Both reads require `maps.read`. Use the returned immutable
  revision for any preview or thumbnail, even after the branch has moved.
- `map.candidate.playtest` requires read and review access. It verifies
  spawn terrain, exports a disposable private copy and discards it. A trusted
  host can call `MapStore::playtest` with a `MapRuntime` to keep an isolated
  playtest open. The built-in rehearsal does not launch a game server.
- A staff session calls `map.candidate.review` with `key` and `decision` set
  to `approve` or `request_changes`. Approval requires a passing report.
  Requesting changes closes the round and invalidates votes. Submit again
  after correcting the map. The reviewer identity comes from authentication.
- `map.release.publish` takes `key` and the report digest in `evidence`.
  Publication recomputes the checks against the current profile, requires
  matching votes and stores an immutable record. The size counts distinct
  current snapshot objects, including pinned assets, excluding parent history.
  `map.release.get` reads the record by `map` and `release`. Published records
  remain independent of future submissions and configuration updates.

Review, publication and channel changes use `maps.release`. Review checks
the review action, while publication and deployment check release access.
A release ID identifies a particular publication even when another map
shares the same manifest.

## Deploy and recover

Use `map.channel.promote` with `map`, `channel`, `release` and
`expected_generation`. Zero creates a channel. The plan shows the prior and
proposed releases and sizes, affected dimensions and consuming server groups.
The controller checks every affected group, including those scaled to zero.
It rejects changes that would leave a group without a compatible variant.
Channels named `prod` or `production`, and all channels consumed by production
groups, require confirmation of the exact plan by staff with `ops.production`.

Use [map template publication](../../crates/atoll-control/README.md) to bind
one or more selectors and a roster to an immutable process revision. A direct
release stays fixed. A channel follows the committed head at each new
allocation. The smallest compatible maximum player count wins, with stable
map and release IDs as tie breakers. Process generation and concrete world
pin commit together. Polls and artifact requests use only that pin.

Managed delivery checks the published snapshot and its pinned assets.
Earlier editing revisions are needed for publication, full verification
and export. Damage confined to those revisions does not block delivery.

`MapStore::prepare_instance` verifies the pinned graph and invokes the
[engine seam](../../crates/atoll-world/src/allocation.rs). The adapter must
restore a fresh private world and finish loading every spawn. A stale
completion, bad object, failed restore or delayed spawn leaves admission
closed. The control plane checks the readiness bit on reports and heartbeats.
The test adapter is in memory. Engine mounting and network transfer of the
full graph belong to the runtime integration.

Use `map.channel.rollback` with the same input shape, the **current**
generation and a previously deployed release ID. A successful rollback
advances the generation and restores retained artifacts without rebuilding.
Running generations keep their original worlds and player progress. A
confirmed exit removes only its own instance pin. The [coordinated collector](../../crates/atoll-world/README.md#reclamation)
traces current candidates, retained publications, runtime and game binaries,
active pins, branch history and explicit checkpoints under one writer barrier.
