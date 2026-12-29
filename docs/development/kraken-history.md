# Kraken history and recovery

All [management operations](kraken-operations.md) use the authenticated
network. Full authoring access is required for history. A consumer grant can
read only its assigned projection, even while a canary is running. Publication
and recovery use the same [atomic storage contract](../adr/0004-storage.md).

## Find and compare releases

Call `kraken.release.history` with `{"environment":"dev","limit":10}`.
The newest retained deployment comes first. Each row gives the release ID,
original parent, generation, snapshot digest and content and artifact counts.
Collection can leave gaps. An old generation number is never reused.

Use `kraken.release.diff` with the following input. To compare a draft, replace
the `to` object with `{"draft":"<draft ID>"}`.

```json
{
  "from": "<older release ID>",
  "to": { "release": "<newer release ID>" },
  "limit": 10
}
```

The [comparison](../../crates/atoll-kraken/src/operations/diff.rs) follows
permanent IDs in deterministic order. It reports keys, pins, schema versions
and definitions, payload fields, reference changes, transitive dependents on
either side, named outputs, carrier allocation and activation requirements.
Object keys use escaped JSON Pointer segments. Array positions are significant.
A missing side is distinct from a present JSON null. Values larger than 512
canonical bytes become digest and length pairs. Longer paths become digests.

The summary covers all changes. Detail pages contain 1–32 rows by request,
with 10 by default. Pass the returned continuation with the same comparison.
An edit or new submission invalidates a draft continuation. Over MCP too,
each page of items carries the summary. To read only the counts, call
`kraken.release.diff_summary` with `from` and `to`. Each page recomputes the comparison in one read
snapshot. A work in progress shows explicit edits on the draft base, with
`build_pending` set until there is a frozen build.

A custom schema can declare `x-atoll-activation` at its JSON Schema root.
Use `live`, `next_match`, `pack_ready` or `restart`. Unknown hints remain
visible. These declarations describe intent. The
[consumer compiler](../../crates/atoll-kraken/src/client/runtime.rs) enforces
the runtime boundary locally. For the built-in schemas a comparison reports
the boundary that servers use: `live` for messages, menus, NPCs and network
settings, `next_match` for games, maps, kits and rewards, and `pack_ready` for
[custom items](custom-items.md), blocks, sounds and everything else that needs
the matching resource pack.

## Restore without rebuilding

1. Inspect the source and compare it with the destination head. Plan and
   apply `kraken.release.restore` with `{"release_id":"<source ID>"}`.
   To restore selected entries, also pass `"entries":["<content ID>"]`.
   Omission selects the complete snapshot. An empty set is invalid.
2. Inspect the returned locked draft and candidate. Review the exact digest
   under the destination policy, then use `kraken.release.publish`. Production
   requires human confirmation of both plans. Delegated credentials can use
   `kraken.entry.restore` to propose a prior payload in an ordinary draft,
   subject to current schema validation and a human vote.
3. Check that the new generation follows the previous head. A complete
   restore reuses the source content, artifact, allocation and snapshot
   digests. The release ID, parent, publication evidence and generation
   identify a new deployment.

The [restore path](../../crates/atoll-kraken/src/restore.rs) never accesses
progress tables, and a complete restore never calls a builder. It checks retained revisions, schemas,
dependency closure, target and capabilities. A schema version conflict on a
deployed identity returns its ID and both versions. Migrate the payload in a
new draft for review. A partial restore retains all other deployed pins and
rejects a stale base. Its entries come with the library files that their
releases are bound to, and the review request checks them together. Outputs
of a caller's own compiler can be reused only when the resulting graph
exactly matches the source build. Otherwise use a full restore or a separate
reviewed build. Restoring a historical pin leaves a retired authoring
identity and its reserved key tombstoned.

The corresponding Rust calls are `Kraken::rollback` and
`Kraken::restore_entries`, followed by submission, review and publication.
Submit a full `Kraken::rollback` or `Kraken::promote` draft before using
`draft.diff`, `draft.entry` or `draft.preview`. Before submission the diff
can be empty and a lookup can show an authored entry outside the transfer.
The management operations submit these drafts when they create them.

## Gate a candidate

After candidate approval and **before** publication, plan and apply
`kraken.rollout.schedule`. The candidate must target the next generation
and have a compatible published parent. This example authorizes recovery
after two distinct rejecting consumers.

```json
{
  "environment": "dev",
  "candidate": "<approved candidate digest>",
  "plan": {
    "generation": 2,
    "groups": ["canary"],
    "start_at": null,
    "reject_at": 2
  }
}
```

Use a UTC timestamp at most 30 days ahead for `start_at` to defer delivery. An
empty group set selects all consumers. Group membership comes from the authenticated grant.
Publish through the normal operation after scheduling. A gate change
invalidates a previous publication plan. The
[hub](../../crates/atoll-kraken/src/distribution/rollout.rs) reserves this
generation for the exact candidate and prevents configuration changes while
the guard is unresolved.

Inspect `kraken.rollout.get` with the environment name. Repeating a rejection
from the same consumer contributes one vote. At the threshold the hub
rechecks the baseline and appends a recovery generation in the rejection
transaction. Canary consumers resynchronize past the failed generation.
Untouched consumers stay on the original baseline. The release audit records
the authorizing publisher and rejection count. No human votes are fabricated.
If the baseline bytes fail verification, the gate halts and records
`kraken.rollout.recovery_blocked`. Publish a verified replacement before
resuming delivery.

Apply `kraken.rollout.finish` with the environment and gated generation to
expand a healthy release, acknowledge recovery or cancel an unpublished gate.
Before the start time of a published release, `"effect": "withdraw"` takes that
release back and publishes the baseline again. State the intended `effect`
(`cancel`, `withdraw` or `deliver`), and the operation refuses if the time has
made another one true. Without it a release before its start is refused.

A gate also ends without a decision, so it never blocks later publications for
good. `kraken.rollout.get` shows when (`completes_at`), and afterwards why
(`completed`):

| Reason | When | Result |
| --- | --- | --- |
| `accepted` | 30 minutes, at least one activation by the canary and no rejection | The content release is open to everyone. |
| `rejected` | 30 minutes, with rejections below the threshold | The baseline is published again. |
| `not_tried` | 30 minutes without an activation by the canary | The baseline is published again. |
| `no_consumer` | 30 seconds, if no proxy or other consumer ever connected to the environment. Servers of following groups do not count | Nobody tried the content release. The baseline is published again. |
| `not_published` | 24 hours after scheduling, without a publication | Other drafts can be published. This one stays guarded. |
| `cancelled` | A person finished the gate before its start time | The baseline is published again. |

The times after a publication count from the latest of the publication, a later
`start_at` and the start of the host. Time while the host is off, or a jump of
its clock, does not count. If the stored baseline is damaged, the gate halts
instead. A halted gate stays until a person decides, and it does not block a
replacement. The host checks gates every five seconds and records
`kraken.rollout.settle` in the history.

A draft whose gate expired as `not_published` appears under `expired` in
`kraken.rollout.get` and stays guarded when it is submitted again. Schedule it
again, discard it, or publish it with `"drop_guard": true`. The plan then warns that every consumer gets the release
at once.

Use `Hub::schedule_guarded` for the same automatic behavior in Rust.
The earlier `Hub::schedule` API retains its manual halt behavior.

## Inspect evidence and collect history

`kraken.history.audit` pages through accepted mutations. It requires
`cms.audit` and no other grant. Owners, admins and the role `duty.audit` hold
it. It never passes to a token, an agent or a linked character.
The [portable audit](../../crates/atoll-kraken/src/history.rs) stores network,
commit sequence, actor, optional delegation, action, hashed target, UTC time,
reason or plan reference, request correlation, before and after digests,
approvals and outcome. Match the request correlation to the host audit.
Review comments, briefs, payloads and consumer failure text stay out of these
rows. Use `Kraken::with_attribution` for trusted direct writes. Calls without
an explicit account or attribution are recorded as system maintenance.

1. Choose a policy, for example
   `{"keep_releases":10,"keep_revisions":5,"pinned":[]}`. The two windows
   apply separately to each environment and identity. Add release IDs to
   `pinned` for long-lived exceptions.
2. Call `kraken.retention.plan` with `{"policy":<policy>}`. Review the exact
   manifests, revisions, candidates, closed overlays and blob addresses.
   Collection protects heads, tombstones, open draft bases and pins, the
   parent used for each open review, retained builds, rollout baselines,
   active consumers and outstanding deliveries.
3. Plan `kraken.retention.apply` with the same policy and the returned
   `digest`. Confirm the destructive plan as staff with `ops.production`.
   Apply recomputes reachability under the writer. If the removal set changed,
   inspect a new plan. Reclaimed generations force a snapshot across gaps.

Collection drops metadata and unlinks this network's unused blob addresses.
Only the store owner can run physical blob GC after combining the roots of
all networks, other domains, outstanding readers and in-flight writes.
Consumer assignments remain pins until superseded. Both planning and
application scan network history, so schedule large collections off peak.
If an earlier cleanup removed the parent of a rebased submission, submit
the draft again for a new comparison. The original comparison requires a
backup that still contains the parent.

The [privacy sweep](../architecture/privacy.md#kraken-attribution-and-content-retention)
owns staff attribution, delegated references and private discussion. It
preserves the mutation sequence, generation tombstones and content pins.
Kraken collection alone removes unreferenced content and releases. An expired
release's original author remains available for independent review until
collection or account erasure. The next privacy sweep checks for collection
even when the rest of the release audit was already anonymized.

## Back up and recover an embedded store

Use the [offline Rust API](../../crates/atoll-kraken/src/retention/archive.rs).
Resolve open rollout gates, publish or discard drafts with an expired guard,
and pause physical GC. The export refuses both, because the archive has no
guards. Export one network with
`Kraken::export_history`, serialize the returned `HistoryArchive` with Serde,
and protect it as sensitive editorial data. It includes schemas, revisions,
tombstones, drafts, review history, candidates, deployment and mutation
evidence, manifests and base64 blob bytes. It excludes consumer sessions,
credentials, operational outbox entries and player progress. The complete
archive must fit in memory.

Use an authenticated backup source. A checksum detects accidental damage
and does not authenticate a sender. Deserialize, call
`archive.verify(network)`, and use a fresh Kraken store bound to that network.
Use `Kraken::import_history_with_privacy(&archive, &erased, cutoff)` to replay
current account erasures and expiry before restored records become visible.
Only use `Kraken::import_history(&archive)` when no decisions need replay.
Import verifies and stages bytes before installing metadata and indexes
atomically. Consumers reconnect with a fresh snapshot. Compare the retained
manifest and blob digests. Replaying privacy decisions can change the
editorial `digest`. The separate `checksum` also covers the mutation log,
so it changes when the destination records the import. Expire the original
offline copy according to the installation's backup schedule.

Kraken collection and history export require a complete reachability index
and refuse detected pre-inventory networks. An offline inventory backfill
for such stores remains necessary. Privacy can still scan those older
attribution tables directly. The schema index rebuild alone cannot supply
the retention inventory.
