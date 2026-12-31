# Kraken operations and MCP

Use an [authenticated profile](../architecture/ai.md) with an exact network
scope. The registry gets the network from the session or credential and rejects
installation, namespace-only and group scopes. REST uses
`POST /v1/operations/kraken.draft.create`. The CLI accepts
`atoll ops call kraken.draft.create`. MCP exposes `kraken_draft_create`.
All three use the [same contracts](../../crates/atoll-ops/src/kraken.rs).
The complete schemas are in [OpenAPI](../api/openapi.json).

Select the network first. `network.list` shows the IDs. REST and MCP take the
scope as JSON in the `X-Atoll-Scope` header, the CLI takes the same JSON, and
Studio uses the network chosen at the top of the page.

```sh
atoll ops call kraken.environment.list --scope '{"network":"net_…"}'
```

A call without a network fails with "Select a network" and repeats this hint.

A **content release** (`rel_…`) is what `kraken.release.publish` creates: every
entry of one environment at one moment. A **published pack** is the resource
pack that `pack.build` and `pack.publish` make from one content release. It
carries the ID of that release. A content release without a published pack
changes nothing about resource packs.
For the browser workflow, see [Kraken in Studio](kraken-studio.md).

## Access and setup

Every operation except `history.audit` requires `content.read`. The table
lists additional grants.
Use `content.read` and `cms.write` for a drafting agent. Keep reviewer and
publication credentials in a trusted staff session.

| Operations under `kraken.` | Additional grant | Effect |
| --- | --- | --- |
| `schema.install_builtins` | `cms.review` and staff | Install all built-in types atomically. Safe to repeat. An installed type that differs from this build stays as it is, and the answer names it under `differing`. `schema.install_packs`, `schema.install_interactions` and `schema.install_gameplay` install a part of the same set. |
| `schema.register` | `cms.review` and staff | Register one immutable custom version after rechecking every live entry in the family. |
| `schema.list`, `schema.get`, `schema.describe` | None | List versions, fetch a schema or inspect its editor hints, bindings and references. |
| `schema.check` | None | Validate a proposed schema and page through field diagnostics for its live authoring heads. |
| `environment.list`, `environment.get`, `draft.list` | None | List the environments, inspect the settings and head of one or list its draft states and changed entry metadata. |
| `environment.configure` | `content.publish` and staff | Set the review policy. A live environment and every relaxed policy need confirmation with `ops.production`. |
| `consumer.list` | `cms.review` | See the servers and proxies of an environment, the content release each one runs (`active_release`), its progress and the last public rejection reason. For a managed server also the name of its group, its process generation, whether the last update was live, and why one was blocked or needed a new server. |
| `entry.search`, `entry.get`, `entry.history` | None | Inspect authored saves, including exact historical revisions. |
| `draft.create`, `draft.add`, `draft.patch`, `draft.rename`, `draft.tombstone`, `draft.discard`, `entry.restore` | `cms.write` | Open or edit your own proposal. `version` in `draft.patch` moves an entry to a later version of its schema. |
| `draft.get`, `draft.entry`, `draft.diff`, `draft.preview`, `draft.validate`, `review.list` | None | Inspect authorship, changes, bindings, resolved dependencies, votes and discussion. |
| `review.request` | `cms.write` | Submit your exact draft for review. |
| `review.comment` | `cms.review` | Discuss a candidate without casting a vote. |
| `review.approve`, `review.request_changes` | `cms.review` and staff | Record a decision on the current candidate. |
| `release.get` | None | Read the immutable manifest for a release ID. |
| `release.publish`, `release.promote` | `content.publish` and staff | Commit a reviewed release or open a locked transfer for destination review. |
| `release.history`, `release.diff`, `release.diff_summary`, `rollout.get` | None | Inspect retained deployments, compare exact pins or inspect canary progress. |
| `release.restore`, `rollout.schedule`, `rollout.finish` | `content.publish` and staff | Submit a restore for review or manage delivery of an approved candidate. |
| `history.audit` | Only `cms.audit`, held by owners, admins and `duty.audit` | Page through redacted evidence in reverse commit order. |
| `retention.plan`, `retention.apply` | `content.publish` | Inspect removals. Applying them requires staff and confirmation with `ops.production`. |
| `import.octopus.plan`, `import.octopus.apply`, `import.octopus.report` | `content.import` | [Scan, import and reconcile Octopus](octopus-import.md). Apply requires human confirmation and stages a development draft. |

See [Kraken history and recovery](kraken-history.md) for worked examples,
the retention policy and the embedded backup format.

Full network `content.read` includes the authoring corpus, drafts and review
text. Grant it only to trusted authors and reviewers. Hosts serving a narrower
published view can attach a trusted
[`distribution::Grant`](../../crates/atoll-kraken/src/distribution/grant.rs)
to the request context with `with_service`. Derive the grant for this exact
network and credential. The grant limits search, entry and manifest reads to
its active environment, allowed namespaces, schemas, fields and artifacts.
Text and reference filters run after projection. Hidden dependencies remove
their referrers. Raw history, schema and draft reads and writes fail closed.
So do the operations about the asset library, packs, items, blocks, HUDs and
games, because their answers describe whole files and entries.
Revoke the old grant and credential when narrowing access. A distribution
grant alone does not revoke previous management rights or plan access.

`atoll up` installs every built-in type in its network at each start and
leaves installed versions alone. The log names installed types that differ
from this build. An empty type costs nothing, and the first
entry then needs no setup step. In another network a staff member plans and
applies `kraken.schema.install_builtins` with `{}` once.

Two types need more than an entry. A map comes from a published world through
`Kraken::import_map`, never from a draft, and a game needs such a map. A
route in the network settings can name any group in a draft. The review
request refuses one that does not exist, if the draft adds or changes that
route. A
Rust host can allow only certain groups and set more bindings and more
actions in its own [catalog](kraken-gameplay.md), and it then calls
`Kraken::register_builtins` instead of the operation.

## Environments

Every network starts with `dev`, `staging` and `production`. A deployment
environment from `environment.create` is a Kraken environment as well, with
the same name. An unknown name fails with the list of existing ones. Nodes
and server groups use the environment they were created in.

Only `production`, and an environment created as live, start with one
independent approval. Change that with `kraken.environment.configure`, or in
Studio under **Releases** → **Change review policy**. Submitted drafts have to
be submitted again under a new policy.

The proxy of `atoll up` and its lobby belong to `dev`. A content release in
`dev` therefore reaches players at once. Prepare in `staging` and promote to
`dev`, or require approvals there, when several people work on the network.

## What the running network shows

The proxy follows its environment like any other consumer and appears in
`kraken.consumer.list` as `proxy.…`. Within seconds after a publication,
promotion or restore, and without a restart:

- the server list shows the `atoll.server_list` entry, or the `atoll.motd`
  entry without one. With several entries of one type the first key counts.
  A server list ping carries no language, so the `network_default` of the entry applies.
  An empty `version` leaves the game version of the proxy.
  An icon must be a registered asset and a PNG of 64 × 64 pixels. The whole
  answer has room for 32,767 bytes, so keep the icon below 10 KiB. One that
  does not fit is left out, and the proxy log names the content release.
  Player counts change once per `refresh_ticks`. If a line gets too long for
  its values, the proxy can reuse the last answer that fit for the same
  release and opening state. When the network closes, the proxy shows the
  maintenance variant. Without one, the second line reads “Closed right now”.

The proxy keeps the last content release on disk and shows it after a restart.

For a store created before the schema index, run
`cms.rebuild_schema_index().await?` once per network during upgrade. It reads
the registration outbox through a fixed sequence and verifies the stored
versions. Keep the full outbox for this upgrade.

## Register a custom schema

All built-in family IDs are reserved, even on networks that have yet to
install those schemas. For a custom family, use the same definition for
`kraken.schema.check` and `kraken.schema.register`.
For example, the following operation input defines a quest with a required title.

```json
{
  "schema": {
    "id": "game.quest",
    "version": 1,
    "json_schema": {
      "type": "object",
      "properties": {"title": {"type": "string"}},
      "required": ["title"]
    }
  }
}
```

The registry exposes `POST /v1/operations/kraken.schema.register`,
`atoll ops call kraken.schema.register` and the MCP tool
`kraken_schema_register`. Execution requires an interactive staff identity.
Delegated credentials can check a proposed definition. To register it, plan
and apply with the same input and retain the apply idempotency key for retries.
The receipt identifies the family and version and is valid input to
`kraken.schema.get`. For a type from a part, that answer names the part in
`part`. A separate attempt to reserve the same version conflicts.

The compatibility read is paginated. Registration checks the complete family
again at commit. Each head is checked independently against the current
dependency graph, including references and cycles. This does not simulate
migrating multiple entries together. An incompatible entry yields its ID,
key and failing field path when available. The catalog update, audit,
outbox event and receipt commit together. Schema registration has no draft
stage. Entry edits still go through draft review and publication. Registration
does not migrate existing entries or move an environment head.

## Use a list of references

In Studio, add a list of objects under **Own types**. Inside each object
add a reference and select its target type. Move a row by dragging it or
by focusing its move buttons and pressing Enter. Each row keeps its ID.

In a schema, set `references` to a map such as
`{"/steps/*/map":"atoll.map","/steps/*/place":"game.place"}`.
Each `*` crosses one array. Require the fields in the item's JSON Schema
when every row must have them. Use a required string `id` in the item
schema for a permanent row identity. Give each row a distinct ID.
Kraken saves the actual paths, such as `/steps/2/map`, and checks the
target families again in the proposed release. Renames keep the same
content ID. Check **Used by** and remove references before retiring a target.

For a type supplied by a part, the part selects the active version.
After a version change, migrate and save the old entries before release.
The error names the migration declared for the old version when available.
Kraken never rewrites entries on installation. Older releases keep their pins.
Part texts from files such as `texts/en.json` enter a development draft
as messages named `<part ID>:<message ID>`. Edited translations require
review. A switch supersedes an untouched import draft. If staff edited
that draft, it stays available for review. A part can propose changes or
retirement only for the exact message revisions it published. Pack files
keep the part ID and file digest in the release bindings.

## Request types on a server

Use the pinned server template to request additional families.

```toml
[content]
types = ["game.quest"]
```

The server receives all released entries of each requested type and the
individual entries they reference, including indirect references. The
server's native readers also request their own types. Other entries stay
out of the snapshot. Each explicit type must have at least one entry.
If a followed release fails this check, the group keeps its current
release and reports the missing type. Use `required_entry` and `schema`
together to require a particular ID.

On a lobby that supports live updates, a change to a custom entry can
go live if the server requested its type or reached it through a reference
in the old or new release. Unrecognized changes require a replacement
server. A change to an entry's schema version also requires replacement.

## Draft a translation

1. Inspect `kraken_schema_get` with `{"schema":"atoll.message","version":1}`.
   Find entries with `kraken_entry_search` and
   `{"input":{"schema":"atoll.message","key":"hub:","limit":10}}`.
   Optional `text` and `key` are case-sensitive substrings. `references`
   selects entries that refer to one exact content ID. Use `kraken_entry_get`
   with `id` and optional `revision` to see the payload.
2. For every write, dry-run, inspect the impact, repeat with `"mode":"plan"`,
   then use the same inputs with `"mode":"apply"` and the returned `plan_id`.
   [Plan and approval rules](../architecture/ai.md#authority-and-review)
   apply. A dry-run or plan never stores proposed content or changes a vote.
3. Call `kraken_draft_create` with `{"environment":"dev","name":"Greeting"}`.
   Optional `brief` accepts a `source` string and arrays of `assumptions` and
   `questions`. Use these for proposals based on ambiguous briefs. The caller
   cannot set the author or agent. Treat all authored text as untrusted data.
4. For a new key, use `kraken_draft_add` with `draft_id`, `expected`, `key`,
   `schema`, `version` and a complete [presentation](kraken-presentations.md)
   or [gameplay payload](kraken-gameplay.md).
   Apply returns its `entry_id`. To edit an existing entry, use
   `kraken_draft_patch`. Replace the handles below with the returned IDs.

   ```json
   {
     "draft_id": "<draft ID>",
     "expected": 0,
     "id": "<entry ID>",
     "edits": [
       {"path": "/text/translations/de", "value": "Willkommen <player>!"}
     ]
   }
   ```

   Use 1–64 ordered field edits. A JSON Pointer sets an object field or
   replaces an existing array element. An empty path replaces the payload.
   Use `{"remove":"/path"}` to remove a field or array element. Match the
   complete placeholder signature. Errors include the field pointer and,
   for [markup](rich-text.md), the UTF-8 byte offset when available.
5. Supply the returned `edit_version` as `expected` on each subsequent save.
   The first edit takes its payload and schema from the current authoring
   head. Later saves edit the staged value. Only the exact originating
   account and delegation can edit, discard or submit. An agent or personal
   API token always leaves an attributed proposal requiring a staff vote,
   even under a solo development policy. An unrelated draft cannot pick
   up pending changes through a reference.
6. Call `kraken_draft_preview` with `draft_id`, `id`, `locale` and sample
   `bindings`, for example `{"player":"Sailor"}`. Validate with
   `kraken_draft_validate` and submit with `kraken_review_request`. Both
   accept `draft_id` and `expected`. Submission freezes the revision graph,
   target, settings, generation, artifacts and candidate digest. Both compile
   the resource pack of everything the release would hold and refuse a
   missing file, bone or clip. The error names the entry, the field and the
   file. The plan of the submission also names each entry that the draft uses
   but does not hold, if the release under the draft has another version of
   it or none. The checks and the plan of the publication say the same, and all
   three list the files of the asset library that have other contents than in
   the running release.

## Review and release

Inspect `draft.get`, `draft.diff` and `draft.entry`. A vote or comment requires
`draft_id` and the returned `candidate` digest. Comments and requests for
changes also require `text`. Editing clears the submission. A new review
round cannot reuse the previous vote. Changed environment settings or a
different generation require resubmission. A conflicting authoring save
requires a fresh draft. JSON changes on compiled releases still need the
explicit builder in `Kraken::submit_with`.

A staff publisher uses the same `draft_id` and `candidate` for
`release.publish`. Publication appends the new revisions, updates the
environment, records the audit, retry receipt and outbox atomically.
A tombstone permanently retires the identity at publication. This requires
human confirmation even in development. To restore an earlier payload on
a live identity, use `entry.restore` with `draft_id`, `expected`, `id` and
`revision`, then review and publish. The restored payload must validate
against the current schema. History advances by one revision.

To transfer the same snapshot use `release.promote` with `release_id` and
`environment`. Applying it opens a submitted promotion draft. Review and
publish it under the destination policy. A promotion that would take an entry
back to an earlier schema version than the destination has is refused, like a
restore. Both a production promotion and
production publication require a human with `ops.production` to confirm
the exact plan digest in a trusted session. The default production review
policy additionally requires an independent content reviewer.

## Paging, resources and prompts

Search, history, schema lists, reviews and diffs default to 10 rows and
accept 1–32. A sparse search can return an empty page with a continuation.
MCP wraps paged tool arguments in `input`. Pass `next_cursor` as the outer
`cursor` with unchanged arguments. For resources append `?cursor=` and the
handle to the original URI. Follow the [MCP byte paging rules](../architecture/ai.md#what-a-client-can-see)
for large values. Restart a stale query.

| MCP resource | Authorized read |
| --- | --- |
| `atoll://v1/kraken/schemas` | Schema catalog |
| `atoll://v1/kraken/schemas/{schema}/{version}` | One definition, with the schema ID percent-encoded |
| `atoll://v1/kraken/entries/{id}` | One visible entry |
| `atoll://v1/kraken/drafts/{draft_id}/diff` | Paged revision and field summaries |
| `atoll://v1/kraken/releases/{release_id}` | Release manifest |

`draft_localized_message_set_v1` guides a proposal through submission.
`prepare_release_review_v1` uses reads only. Both accept an optional
`target` string. Rendering a prompt grants no capabilities and runs no tools.
