# Kraken CMS

Kraken manages authored content and desired configuration. The unit of publication is a complete release for one environment. Each consumer activates a consistent snapshot at its own safe boundary.

The Steps column cites `raphael-goetz/atoll/docs/ROADMAP.md`. `raphael-goetz/atoll/docs/architecture/crate-map.md` assigns the CMS and its runtime client to `atoll-kraken`. See [content](content.md) for asset compilation, [platform](platform.md) for shared storage and access control, and [operations](ai.md) for change plans.

## Identity, history and schemas

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| KR-001 | MUST | Keep authored definitions separate from accounts, player progress, transactions, sanctions, evidence, presence, leases and live capacity. | Review table ownership and export a release from a populated network with no operational records in it. | 4, 61 |
| KR-002 | MUST | Give each entry a permanent ID and a unique namespaced key within its network, with references bound to the ID. | Race two creates for one key, then rename the winner and resolve existing references. | 61 |
| KR-003 | MUST | Append each saved revision with its parent, schema version, payload, dependencies and canonical digest. | Reorder object fields and compare digests, then change an ordered array and check that history retains both versions. | 61 |
| KR-004 | MUST | Tombstone retired IDs permanently and keep every revision and artifact needed by a retained release or active consumer. | Delete an entry, reject ID reuse, run garbage collection and restore a release that still uses it. | 61, 64 |
| KR-005 | MUST | Support versioned built-in and game-defined schemas with explicit migrations and compatibility checks for retained releases. | Migrate an old fixture twice, read both generations and reject an unsupported downgrade. | 61, 66, 92 |
| KR-006 | MUST | Validate types, required fields, references, dependency cycles, assets, action permissions and runtime capabilities with errors at the offending field. | Submit a negative fixture for each failure and check its entry ID, field path and suggested correction. | 61, 62 |
| KR-007 | MUST | Provide exact lookup, bounded cursor search and a separate history query with deterministic ordering and explicit scope. | Page through duplicate sort values, similarly named keys and old revisions across two networks without leaks or omissions. | 61 |
| KR-008 | MUST | Enforce environment, namespace, type, field and action permissions on reads, writes, subscriptions, exports and artifact retrieval. | Limit a translator to one locale and attempt cross-scope access through each path including a known digest. | 12, 61, 63 |

## Drafts, review and release history

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| KR-009 | MUST | Isolate draft edits, deletions and previews from all published environments. | Watch development and production during a draft edit and compare their heads and consumer snapshots. | 62 |
| KR-010 | MUST | Require the expected edit version on save and return conflicting field paths with base, current and proposed values to authorized editors. | Race edits to one scalar, a reorder and deletion against an edit, then resolve each without losing either proposal. | 62, 69 |
| KR-011 | SHOULD | Merge disjoint edits by stable element ID and preserve independent changes on both branches. | Merge concurrent edits to different fields and check that ambiguous ordering still requires a decision. | 62, 69 |
| KR-012 | MUST | Keep separate development, staging and production heads and promote the same pinned revisions and artifacts with a preview of effective overrides. | Promote through all three environments, compare hashes and inspect the one intentional environment difference. | 62, 69 |
| KR-013 | MUST | Enforce draft submission, requested changes, approval, build and publication transitions under an explicit per-environment review policy. | Exercise a solo development workflow, a reviewed production workflow and attempts to skip rejected or failed states. | 62 |
| KR-014 | MUST | Bind each approval to the candidate digest, resolved dependencies, base generation and target environment. | Change the schema, dependency, draft, target or base in turn and require renewed approval. | 62, 70 |
| KR-015 | MUST | Freeze an immutable manifest listing exact revisions, schemas, dependency edges, artifact hashes, compatibility constraints and the preceding release. | Rebuild a release from its manifest after newer entries exist and compare the entire dependency closure. | 62 |
| KR-016 | MUST | Stage and verify all required artifacts outside the write transaction before publication can advance a head. | Inject compiler failure, missing bytes and a digest mismatch and confirm readers stay on the prior release. | 62 |
| KR-017 | MUST | Compare the expected environment generation and atomically commit the release, next generation, active head, audit event and delivery outbox. | Race two publishes, interrupt each commit stage and retry the winner, checking for one complete generation and one event identity. | 62, 67 |
| KR-018 | MUST | Show semantic changes to values, schemas, assets, downstream dependents and activation policies between any two retained releases. | Compare a rename, changed translation, removed dependency and new pack against a reviewed diff. | 64, 69 |
| KR-019 | MUST | Restore a compatible retained manifest as a new audited generation while preserving intervening history. | Publish A then B, restore A during delivery of B and verify monotonic history and identical A artifact hashes. | 64 |
| KR-020 | COULD | Roll out a candidate on a schedule or to selected consumer groups with a rollback threshold for rejected activations. | Simulate a canary crossing its rejection threshold and check that untouched groups remain on the working release. | 62, 63, 64 |

## Delivery and safe activation

The tick and pack integration points are `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/server/ticker.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/play/resource_pack_response.rs`. The following checks distinguish delivery, staging and actual use.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| KR-021 | MUST | Start each WebSocket subscription with an authorized snapshot at a known generation followed by every later committed change in order. | Publish while a proxy and two servers subscribe and compare their views with the release log. | 63 |
| KR-022 | MUST | Project entries by identity, environment and capabilities, advancing the cursor even when a generation changes no visible entries. | Publish a server-only definition and verify the proxy sees a cursor advance with no private payload. | 63 |
| KR-023 | MUST | Replay missing generations on reconnect and automatically fetch a fresh snapshot after a gap, compacted cursor or changed projection. | Drop, duplicate and reorder messages, compact history during an outage and compare recovered digests. | 63 |
| KR-024 | MUST | Bound delivery queues, caches and compiler concurrency and signal a reset when a slow consumer cannot retain the required updates. | Stall one subscriber during a burst, verify the limits and check that it converges without delaying healthy peers. | 63 |
| KR-025 | MUST | Persist the latest two verified manifests with their required local artifacts and switch the active pointer atomically. | Cut power during each download and pointer change, corrupt the newest snapshot and start from the remaining compatible one. | 63 |
| KR-026 | MUST | Start offline from a verified compatible cache, expose snapshot age and degraded status and withhold readiness when no safe snapshot or required fresh policy exists. | Test a cold install, stale routing policy and warm offline restart followed by reconnection. | 63 |
| KR-027 | MUST | Decode, validate and compile off the simulation thread and serve typed gameplay reads solely from immutable memory. | Instrument file and network calls during a publication under bot load and assert none occur in tick reads. | 21, 63 |
| KR-028 | MUST | Apply a complete compatible snapshot at the declared live, next-match, pack-ready or restart boundary for each dependent set. | Publish a message, scoring change, new visual and world change together and inspect effective revisions before and after each boundary. | 50, 63 |
| KR-029 | MUST | Acknowledge staging, activation or rejection with consumer identity, generation, time and failure details while retaining the last working state on rejection. | Send an incompatible schema to one server and compare its rejection and effective values with healthy peers. | 63 |
| KR-030 | SHOULD | Stage a small publication in under one second at p95 across 20 local consumers with 10,000 objects, excluding asset downloads (provisional). | Benchmark commit-to-staged latency over repeated single-entry updates, recording hardware, payloads and per-consumer percentiles. | 63, 99 |
| KR-031 | SHOULD | Keep incremental idle Kraken resident memory at or below 64 MiB with 10,000 small objects, excluding browser and pack assets (provisional). | Benchmark matched runs with and without Kraken on the same machine and publish the fixture sizes and memory delta. | 63, 99 |

## Built-in content and Studio

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| KR-032 | MUST | Publish localized rich text with typed placeholders, required locales and a cycle-free fallback from exact locale through language, network default and packaged text. | Test missing translations, placeholder drift, malformed formatting and fallback order with two locales. | 65 |
| KR-033 | MUST | Validate and preview sidebars, tab lists, server-list entries and MOTDs with bounded refresh rates and typed data bindings. | Render a multi-locale fixture in Studio and on a client, then reject an unavailable binding and an excessive refresh rate. | 65, 69 |
| KR-034 | MUST | Version network settings, logical routes, maintenance presentation, scheduled events and feature flags with validated destinations and activation times. | Advance two lobby clocks across a scheduled activation during a disconnect and reject an unknown route group. | 51, 65, 66 |
| KR-035 | MUST | Resolve game rules, maps, kits, rewards, items, blocks, mobs, menus, NPCs, sounds, fonts and scenes through the same revision and release workflow. | Publish a linked game fixture and remove each required dependency in turn to verify publication fails at its referring field. | 31, 66 |
| KR-036 | MUST | Restrict authored interactions to registered, typed bindings with permission checks and bounded parameters. | Reject an unknown action, a raw console command and an unauthorized menu destination. | 40, 49, 66 |
| KR-037 | MUST | Provide a searchable Studio explorer, schema designer and generated entry forms with reference pickers and inline diagnostics. | Create a game schema, find its entries by type and dependency and fix an invalid reference without editing raw storage. | 69 |
| KR-038 | MUST | Let reviewers compare rendered locales and effective environments, inspect affected consumers, request changes, approve and promote in Studio. | Conduct a translation review with a missing locale and a staging override and inspect the resulting release. | 69 |
| KR-039 | MUST | Display desired, downloaded, staged and active generations and rejection reasons per consumer in Studio. | Pause separate consumers at each state and compare the dashboard with their actual runtime snapshots. | 63, 69 |

## Integration and migration

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| KR-040 | MUST | Send signed, timestamped release webhooks from the outbox to approved destinations with stable event IDs, bounded backoff, delivery history and manual replay. | Simulate a lost acknowledgement, duplicate delivery, expired signature and exhausted retries, then replay from the failed queue. | 67 |
| KR-041 | MUST | Offer an Octopus migration dry run against an allowlisted read-only source or offline export with source-version checks and no writes to either system. | Compare both stores before and after a scan containing unsupported, duplicated and out-of-scope records. | 68 |
| KR-042 | MUST | Verify every returned source key, exclude operational and transient records by default and quarantine ambiguous mappings or broken references. | Import mixed editorial, cached, player and expired fixtures and reconcile accepted, excluded, invalid and unmapped fields. | 68 |
| KR-043 | MUST | Import into a development draft with stable source mappings, revision provenance, count and digest reconciliation and explicit gaps in available history. | Run twice against the same export with missing revisions and verify a single draft result, a gap report and unchanged production. | 68 |
| KR-044 | MUST | Expose typed MCP search, schema, patch, preview, validation, review, publish and restore operations with agent edits confined to attributed drafts until approved. | Submit an agent patch, deny a direct promotion and release the reviewed candidate with authorized human confirmation. | 70, 95 |
| KR-045 | SHOULD | Preserve schemas, history, manifests, audit references and artifacts across export, restore and optional PostgreSQL migration. | Run the same publication, conflict, authorization and recovery suite on each supported adapter and compare restored digests. | 61, 64, 97 |
