# Map preview jobs

A preview belongs to a map and an immutable branch revision in one authorized
scope. Rendering leaves the world, pack and branch heads unchanged. See
[Map tiles](map-tiles.md) for the binary formats, coordinates and material
bindings, and [the operation registry](operations.md) for the shared
dry-run, plan and apply protocol.

## Render and read a revision

The [preview handlers](../../crates/atoll-ops/src/previews.rs) register with
`Registry::standard`. Use the same input on REST, CLI and MCP.

| Operation | Grant | Input | Result |
| --- | --- | --- | --- |
| `map.metadata` | `maps.read` | `map`, `branch` | Current revision and metadata |
| `map.pictures.get` | `maps.pictures.manage` | Empty object | Installation source, required version, generation and any local file problem |
| `map.pictures.configure` | `maps.pictures.manage` | `source`, optional `path`, `accept_minecraft_eula`, `expected_generation`, `check_again` | Plan and apply the installation choice |
| `map.render` | `maps.write` | `map`, `branch`, `revision` | A durable `job_id` on apply |
| `job.get` | `jobs.read`, `maps.write` | `job_id` | Owner-visible progress, state, diagnostic and result reference |
| `job.cancel` | `jobs.cancel`, `jobs.read`, `maps.write` | `job_id` | Owner-visible cancellation outcome on apply |
| `tiles.status` | `maps.read` | `map`, `revision`, optional `report` | Published report digest, renderer version, tiles, coverage, diagnostics, changed chunks and thumbnail digests |
| `tiles.get` | `maps.read` | `map`, `revision`, `key`, optional `report` | One immutable binary tile |
| `tiles.thumbnail` | `maps.read` | `map`, `revision`, optional `report` and `preset` | The selected deterministic PNG and its dependency key |
| `tiles.atlas` | `maps.read` | `map`, `revision`, optional `report` | Private client sprites used in this build |

[Map permissions](map-metadata.md#project-world-and-region-access) also apply
to the entire source revision. Rendering requires edit rights on the world
and its regions at admission and publication. Tile, atlas, thumbnail and status
requests check current read rights even for a previously published build.

1. Select the map ID from `map.list` and read the revision of the chosen
   branch. Plan and apply `map.render` with that exact revision. The preview
   reports the worker budget and warns when the offline palette is active.
   A changed branch head or render policy invalidates publication. Editors
   can also request a picture of an archived head or an older revision
   still retained for that map. The worker checks membership again before
   publication. The status field `can_render` reflects current edit access.
2. Pass the receipt to `job.get`. Only a committed job reaches 100 percent.
   On success, remove the `blake3:` prefix from `result_ref` to obtain the
   `report` value for this build. Digests in operation inputs are 64 lowercase
   hexadecimal digits.
3. Read `tiles.status` with this report. Omitting `report` selects the latest
   published build of that revision. Keep the report pinned while browsing
   so a second render cannot change the selection. A missing publication or
   a report outside the requested map and scope returns `not_found`.
4. Request a tile using its `key` from the report. The artifact operations
   return `key`, `digest`, `media_type` and `data_base64`. Decode standard
   base64 and verify the resulting bytes against the BLAKE3 `digest`. For
   tiles, that digest also appears in the report as `blob`. Recheck
   authorization on every read. A tile key grants no access to arbitrary
   blobs. A PNG has a separate camera-dependent key. The atlas key is its digest.

When the report has an `atlas`, Studio fetches
`GET /v1/maps/{map}/{revision}/atlas/{report}` and verifies it against that
digest. All real-block reads require a direct staff session with current
access to the entire map. The route checks membership of the pinned report
in the requested map, revision and scope. Client pictures and atlases use
`Cache-Control: private, no-store`, including the JSON operation responses.
Immutable detail tiles use private caching with revalidation. A URL alone
cannot open a picture.

On a low-memory graphics card, atlas allocation can still fail after Studio selects a graphics backend.
A chunk with only some saved light data can pick up different lamp light depending on which neighbours need lighting rebuilt.

## Host configuration

The installation setting is off by default. Only installation owners and
administrators can read or change it. The [settings operations](../../crates/atoll-ops/src/previews/settings.rs)
share the store used by job admission, worker recovery and publication.
API and agent credentials cannot receive this grant. Changes require a
direct staff session. Each step checks the game version and the generation
of the source. A change invalidates checkpoints and private reports,
including pinned ones. On opt-in, staff can still open the existing palette
picture for the same revision. Its status includes `refresh` until the
worker publishes the replacement and retires the palette report together.

The trusted host can deserialize the following default
[`RenderConfig`](../../crates/atoll-mapgen/src/lib.rs) and pass it to
`atoll_ops::RenderService::new`. These are library configuration fields.
`map.render` rejects client-supplied rendering policy and filesystem paths.

```json
{
  "vanilla": { "source": "disabled" },
  "memory_bytes": 536870912,
  "levels": 3,
  "max_quads": 250000
}
```

With no service installed, the default works offline. The original palette
supplies flat colors for missing vanilla resources. Project and generated
resources still come from the snapshot's pinned pack. To change the
[vanilla source](../../crates/atoll-mapgen/src/vanilla.rs), supply one of
these inputs to `map.pictures.configure`.

| Setting | Behavior |
| --- | --- |
| `{"source":"disabled"}` | Restore palette previews. |
| `{"source":"local"}` | Look under the launcher's versions folder on the host. An optional absolute `path` selects a specific JAR. Follow links, check the opened regular file (up to 96 MiB), validate the release, stone blockstate, model and PNG, then pin its digest. |
| `{"source":"mojang","accept_minecraft_eula":true}` | Use only after the operator has explicitly accepted the Minecraft EULA. Fetch the pinned client over HTTPS through Mojang's version manifest and verify the release metadata and client SHA-1 before caching the archive privately. |

Studio starts with an unchecked [Minecraft EULA](https://www.minecraft.net/eula)
box. Only a direct staff request can accept it. API tokens, MCP and Tern
cannot supply consent. Missing consent rejects the choice before a download
or cache lookup. A collected download cache can be repopulated while the
source remains enabled. The installation's encrypted disaster-recovery backup
includes the private blob pool. Keep it private. Resource packs and world
exports follow their own references and contain no preview artifacts.

For custom budget or pressure controls, attach a clone of the same service with `Context::with_service` when creating
request contexts and when restoring the initiating principal for
`Registry::run_jobs`. The host supplies the tick or memory pressure signal.
Call `service.set_pressure(true)` to defer new render work and
`service.set_pressure(false)` when capacity returns. Without a signal,
rendering proceeds under the configured budget. The default 512 MiB limit
applies to renderer admission and allocations, separate from the rest of the
control process. An exhausted render budget fails the job with
`rate_limited`.
A manual render observes the host pressure signal but skips the automatic worker’s occupied-server tick check.

## Checkpoints, cancellation and retention

The [job worker](../../crates/atoll-ops/src/jobs/worker.rs) leases one
replayable step at a time for up to 30 seconds. A process-wide permit admits
one render step even if several workers share the queue. Contention or
pressure yields the lease for one second without advancing progress. A step
can also save a new checkpoint before a full percentage point has elapsed.
The private checkpoint holds an immutable object reference, progress and a
configuration fingerprint. The [one-hour staging deadline](../../crates/atoll-ops/src/jobs/mod.rs)
continues to run while work is deferred.
The worker checks elapsed time between tiles, so a complex tile or final atlas can exceed the lease.

Plan and apply `job.cancel` to discard pending work. A step already executing
may finish computing, but its stale lease cannot publish. Cancellation after
commit sets `cancellation_after_commit` and leaves the published build
available. Publication commits the scoped report reference, job completion,
audit and event in one transaction. An unsuccessful replacement leaves the
previous preview readable within the same settings generation.

After a source change, the installation worker queues current main branches
first and then retained comparisons for active maps. It admits one automatic
job at a time, skips revisions over 1,024 terrain chunks, and yields under
tick pressure. Each revision gets one automatic attempt per game version
and settings generation. Reapplying the same setting does not schedule
another pass. **Check again** sends `check_again: true`, the current
`source` and `expected_generation`. It rechecks a local file or reuses
existing download consent. With the same source this advances the attempt
number without invalidating good pictures or interrupting work. Archived
maps and large revisions still need a manual render.

When collecting the shared blob pool, include
`atoll_ops::mark_render_roots(&store, tx, live)?` alongside the other
non-world roots in the callback to
[`MapStore::collect`](../../crates/atoll-world/src/snapshot.rs). Retry later
on conflict while a render is running. This prevents a sweep from deleting
an older object reused by a pending build. The callback retains every
published report, its tiles, private atlas and both thumbnails, including
earlier builds of the same revision in the current generation. A successful
refresh releases superseded roots unless another map still uses them.
Switching off blocks access immediately, but old private files can remain in storage and backups until replacement or cleanup.
Replacing a generation scans all builds and rewrites the shared root list while holding the store writer.
For each map, the maintenance run keeps the pictures of
every revision that is still named somewhere and of the 20 newest earlier
ones, and forgets the rest. The next sweep of the pool reclaims their bytes. Abandoned checkpoints and unreferenced artifacts can be reclaimed
after the store's grace period.

The [offline operations test](../../crates/atoll-ops/tests/all/maps.rs) exercises
a synthetic Anvil revision, scope checks, pressure, cancellation, budget
failure, worker replacement, collection and verified artifact reads.
