# Import Octopus into a Kraken development draft

Use this workflow for a one-way migration of authored content. The importer
reads a bounded snapshot, checks it against registered Kraken schemas and
proposes changes in `dev`. Review and publication remain separate
[Kraken operations](kraken-operations.md). The importer never publishes,
deletes a Kraken entry or sends a mutation to Octopus.

## Supported sources

Atoll supports **Octopus gRPC API v1 with per-write versions** and its
corresponding MongoDB collection layout. The reference client contract is
SDK 0.7.0. No server build-version handshake, source checksum service or
Octopus-specific export endpoint was found. Compatibility is pinned to the
wire and storage formats. There is no claim of compatibility with other
server releases just because a deployment has the same product name.

* A permanent key consists of a concrete collection, a dot and a canonical
  hyphenated UUID. Collection names use ASCII letters, digits, hyphens and
  underscores. The reserved collection `system` is unavailable. The read
  projection uses lowercase UUID spelling. The database stores the UUID as
  binary subtype 4. UUIDs in nested values become strings.
* Values are JSON objects with nested objects, arrays, numbers, booleans,
  strings and nulls. The network API represents numbers as doubles. Prefer
  a database backup when exact integer precision beyond that range matters.
* A fresh entry starts at version and revision one. Each write increases the
  version. Preserving a previous value also increases the revision. Replacing
  the value in place can leave no record of earlier writes. Creation time and
  the database row ID are metadata, never entry identity. Expiry, deletion and
  cached storage mark records as transient. Some deleted rows are already
  invisible to the service. Missing or zero versions cannot establish identity.
* Game clients can read a known key, query a collection or listen to patterns
  for changes. A subscription cannot reconstruct lost history. Atoll uses
  only the permanent-store v1 query, including retained history. Each returned
  key must belong to the requested collection. The server may apply a pattern
  only at collection granularity.
* Set `api_version` to `1`. Unknown versions and an unavailable v1 method
  fail the scan. MongoDB dump files contain no API marker, so the operator
  must verify their origin and pin the layout in the profile. Invalid rows
  are quarantined. Never relabel a legacy dump to bypass the check.

**Use a read-only source.** Give the source service read-only database
access or use an isolated read-only replica. The server can attempt cleanup
of empty collections during reads. A query-only client alone cannot control
server maintenance. Use an offline copy if this isolation is unavailable.

## Configure the control host

Set `ATOLL_OCTOPUS_CONFIG` to the path of a JSON file readable by the control
host and its job worker, then start (or restart) `atoll up` or `atoll api
serve`. Without the variable the import answers `Octopus import is not
configured`. If the control host cannot reach a running Octopus, use a profile
that reads an [offline export or dump](#offline-alternatives) instead. Keep the file under operator control. Use one stable
alias per source and network. Aliases accept 1–64 ASCII letters, digits,
underscores or hyphens. Only the alias crosses the operation boundary.
Replace the synthetic network ID, locations and schema with local values.

```json
{
  "allowlist": ["https://cms.example.invalid"],
  "profiles": {
    "editorial": {
      "network": "net_01J00000000000000000000000",
      "source": {
        "network": {
          "api_version": 1,
          "base_url": "https://cms.example.invalid",
          "credential_env": "ATOLL_OCTOPUS_READER",
          "namespaces": ["news"]
        }
      },
      "mappings": [
        {
          "prefix": "news.",
          "target": "hub:{uuid}",
          "schema": "notice",
          "version": 1,
          "fields": {"headline": "text", "related": "next"}
        }
      ]
    }
  }
}
```

Set the named environment variable from the source's read-only credential
on the control host. Atoll passes it as sensitive authorization metadata.
The network adapter accepts an exact allowlisted HTTPS origin with native
certificate verification. Plain HTTP is limited to a literal loopback
address, for example the local end of a secure tunnel. Paths, user info,
queries, fragments and redirects cannot choose another destination.

Each pass reads up to 128 distinct collections, 100 records per page,
10,000 rows and 16 MiB in total. Individual replies are limited to 4 MiB.
A read has four seconds and at most two retries for transient failures.
The complete network scan has 20 seconds. The client follows the next-page
indicator because the reported total can be cached. It compares two passes
before planning. This detects drift but cannot provide snapshot isolation.
Freeze writes or take a consistent backup for cutover. Split larger sources
by collection and keep mutually dependent entries together.

### Offline alternatives

Replace the entire `source` object with one of these forms.

* For a MongoDB directory backup, use
  `{"dump":{"api_version":1,"namespace":"news","file":"backup/news.bson"}}`.
  Specify the actual collection name. Plain BSON and gzip-compressed
  collection files are supported. Archive containers, database credentials
  and a running database are unnecessary. The file and its expanded contents
  must each fit in 16 MiB.
* For a portable JSON export, use `{"export":"backup/editorial.json"}`.
  Wrap the exported collection arrays in the **Atoll envelope** below.
  MongoDB Extended JSON UUIDs and numeric wrappers are accepted. A textual
  key must include the same collection as its containing array. Duplicate
  JSON members are rejected.

```json
{
  "api_version": 1,
  "collections": {
    "news": [
      {
        "key": "news.00000000-0000-0000-0000-000000000001",
        "revision": 1,
        "version": 3,
        "data": {"headline": "Festival starts tomorrow"}
      }
    ]
  }
}
```

The example requires a registered version 1 `notice` schema accepting
`{"text":"Festival starts tomorrow"}`. Use the
[synthetic history fixture](../../crates/atoll-import/tests/fixtures/versions.json)
for a multi-version example. A JSON row can carry an optional `digest` of
its data as 64 lowercase BLAKE3 hex digits. The importer recomputes every
digest using [Kraken canonical JSON](../../crates/atoll-kraken/src/canonical.rs)
and checks any supplied checksum. A computed digest detects changes between
scans. It does not authenticate the producer.

## Map and review

Install the destination schemas before scanning. With no rules, the importer
tries the exact collection name as a version 1 schema and maps the object
unchanged to `{namespace}:{uuid}`. An unknown schema is quarantined. With
explicit rules, choose exactly one literal `key` or `prefix` per rule.
There is no precedence between overlapping rules. Kraken keys remain
lowercase, and two source identities cannot own the same destination.

An omitted or empty `fields` preserves the entire object. A nonempty map
renames top-level source fields to destination fields. Every returned field
must have a unique destination. Nested values retain their structure.
At schema-declared reference pointers, use a full source key in the scan
or a canonical Kraken content ID. Arrays are supported. Forward references
are resolved before graph checks. Missing targets, wrong schema families,
cycles and dependent proposals are quarantined. So is every row for a
[map](kraken-gameplay.md) entry, because only the import of a published world
can confirm its terrain.

Operational collections such as player state, presence, counters, locks,
sessions and caches are excluded even when a selector matches them. The plan
names the collection. If a collection holds content and only its name looks
like that, for example `treasure_caches`, set `"content": true` in its mapping
rule. TTL,
scheduled deletion and cache flags also exclude a row. A rejected latest
version cannot revive a previous value. Restrict source selection to known
editorial collections. Names alone cannot identify personal data stored under
an arbitrary key. Treat imported text as untrusted content.

## Run the migration

Use a [remote CLI session](../api/README.md) with `ATOLL_SERVER`, a staff
session in `ATOLL_SESSION` and an exact network scope. All three operations
need `content.import` and `content.read`.
The owner has both. A dedicated role can grant them separately from release
rights. Use `jobs.read` to poll the job. The original author and delegation
need `cms.write` to edit, discard or submit the resulting draft. Grant it
before importing if that identity will continue the review workflow.
A limited distribution view cannot access the import. Set the scope variable
in these examples to a JSON object like
`{"network":"net_01J00000000000000000000000"}`.

```sh
atoll ops call kraken.import.octopus.plan --scope "$SCOPE" --input '{"profile":"editorial"}' --json
atoll ops call kraken.import.octopus.apply --scope "$SCOPE" --input @summary.json --review --json
atoll ops call job.get --scope "$SCOPE" --input @receipt.json --json
atoll ops call kraken.import.octopus.report --scope "$SCOPE" --input @result.json --json
```

1. Inspect the dry run. The scan writes no files, blobs, drafts, reports or
   registry plans. REST and remote MCP check the credential without updating
   its usage timestamp or refreshing its lifetime.
   Access denials still follow the security audit policy. Transport login
   and MCP connection authentication have their own activity records.
2. Save just the returned `output.summary` object as `summary.json`. Check the
   per-key decisions and matching digest before confirming in a trusted
   staff session with `--review`. The usual mutation modes apply to
   `kraken.import.octopus.apply`. Creating a registry plan for that job is
   separate from the write-free source scan.
3. Save the apply response's `output` object containing `job_id` as
   `receipt.json`. Poll until `output.state` is `committed`.
   The worker checkpoints the validated fingerprint, then re-reads the
   source. Restarting resumes from that checkpoint. The final transaction
   rechecks consent, grants, the source and draft state. Drift requires a
   fresh scan. No partial draft or receipt survives a failed commit.
4. Save `{"result_ref":"blake3:<digest>"}` using the complete
   `output.result_ref` in `result.json`. Check the report before requesting a review
   of the development draft. Discarding a draft does not publish any content.

[OpenAPI](../api/openapi.json) exposes the dotted names under
`POST /v1/operations/`. MCP uses `kraken_import_octopus_plan`,
`kraken_import_octopus_apply` and `kraken_import_octopus_report`.
An agent can propose the job. A staff reviewer must confirm the exact
[delegated plan](../architecture/ai.md#authority-and-review).

## Reconcile and retry

The plan lists one decision per returned row, including a reason for each
exclusion or quarantine. Operational and malformed keys appear as fingerprints.
Mapping numbers start at one in file order. Zero denotes inference. Counts
refer to accepted versions, so a single entry may have several writes.
BLAKE3 covers ordered triples of source key, version and value digest. The
source digest uses the original object. Field conversion and resolved IDs
can change the mapped digest. The target digest is recomputed from stored
values and must equal the mapped digest. The latest proposal for every
changed ID is also checked against the saved draft. Gaps give inclusive
ranges of missing write versions. The scan cannot infer keys already deleted
or writes after the latest visible version.
If a version is quarantined, check that key against the export. A reported
gap can include the quarantined version or omit missing writes before it.

Kraken reserves one provisional revision per entry in a draft. Only the
newest accepted value for each entry is proposed for review. Each retained
source version has immutable provenance with its exact mapped payload, source
and target digests, draft ID, edit version and provisional pin. Earlier source
values never become invented published revisions. The
[import API](../../crates/atoll-import/src/octopus/report.rs) resolves them
by network, profile, source key and version. Include the embedded store in
backups to preserve these mappings and receipts.

A fresh job for an identical snapshot reuses its report and leaves the draft
and Kraken audit unchanged. A higher version extends the same editing draft
under its original author and delegation. A published draft allows a new
development draft against the matching authored heads. Manual edits,
discarded drafts, changed destination identity and conflicting versions
require investigation. The importer never silently overwrites these conflicts.
