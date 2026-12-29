# Moderation, live support and privacy

The Steps column refers to `docs/ROADMAP.md`. Under `docs/architecture/crate-map.md`, `atoll-moderation` owns cases, sanctions, chat policy, evidence, appeals, support and privacy jobs. [Network](network.md) owns live session authority and admission routes. [Platform](platform.md) defines shared identity, authorization and audit controls.

## Player records and staff authority

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MD-001 | MUST | The player registry associates profiles, identity history, account links and sessions with a network-scoped player UUID and exposes opaque references to callers without identity access. | Rename a player, reuse the old display name on another profile and compare restricted and privileged lookups. | 81 |
| MD-002 | MUST | Staff actions target the current session epoch, proxy, backend and world and display when that information was last confirmed. | Delay a presence update during transfer and verify a stale action cannot affect the replacement session. | 56, 81, 86 |
| MD-003 | MUST | Linking a player to an external account requires verified control of both accounts and consumes an expiring confirmation once, with unlinking invalidating dependent sessions. | Test a Discord link, race two confirmations, test expiry and refusal, then unlink and retry the old session. For Discord, `crates/atoll-auth/src/players/discord/tests.rs` runs all five cases with a generated key and `crates/atoll-api/tests/all/discord.rs` runs the public endpoint. | 81, 88 |
| MD-004 | MUST | Staff permissions distinguish support, evidence, sanctions, appeals, privacy and audit duties independently of commercial rank, social role or visible identity. | Review role templates and test a disguised player, a group leader and a support agent against restricted actions. | 12, 81, 86 |
| MD-005 | MUST | Every sanction decision checks target hierarchy, scope, permitted duration, permanent-action capability and expected revision. | Try self-targeting, a protected target, a cross-group action, an excessive duration, an unauthorized permanent ban and a stale edit. | 12, 82 |
| MD-006 | MUST | Staff audit covers decisions and reversals, evidence reads, sensitive searches, observation, account changes, support actions and any economy adjustments using redacted references. | Exercise allowed and denied actions and verify correlation, actor, target and outcome without conversation bodies in the log. | 12, 82, 84, 86, 87, 90 |

## Sanctions and enforcement

Admission invokes the checks in [NW-017](network.md). The runtime enforces policy at the final decision point in [RT-015](runtime.md). Each policy revision must be recoverable even when an edge misses an event.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MD-007 | MUST | Staff can warn, kick, issue timed or permanent bans and channel mutes, and revoke restrictions while preserving decision history under the retention policy. | Exercise every action with a virtual clock, including expiry at the exact boundary, then reopen the history after restart. | 82 |
| MD-008 | MUST | Each sanction records a case reference, issuer, subject, reason, scope, policy revision, player-facing explanation, start time and optional expiry. | Change a [Kraken](cms.md) reason template and verify prior decisions retain their original terms and timestamps. | 65, 82, 84 |
| MD-009 | MUST | One transaction commits a sanction change, its audit event, the effective restriction and a durable notification with a monotonic subject revision. | Inject failure at every write and verify an all-or-nothing result after recovery and retry. | 9, 12, 82 |
| MD-010 | MUST | The effective policy evaluates all applicable restrictions at login, reconnect, transfer and live updates, retaining overlapping restrictions independently. | Revoke a group ban while a network ban remains, then attempt each path before and after the network ban expires. | 17, 56, 82 |
| MD-011 | MUST | A live ban must reach every healthy proxy and disconnect affected sessions in under one second at p99, a provisional target. | Benchmark from commit to the last acknowledgement and required disconnect under declared multi-proxy load and fail on any missing response. | 56, 82, 99 |
| MD-012 | MUST | A kick applies once to its target session epoch and cannot disconnect a later session. | Replay the event before and after reconnect and check for exactly one disconnect. | 56, 82 |
| MD-013 | MUST | Proxies persist enforcement cursors and reconcile gaps in policy revisions before reporting synchronization. | Drop, duplicate and reorder changes, restart a proxy and compare its effective restrictions with the authority. | 56, 82 |
| MD-014 | MUST | When moderation authority is unavailable, the edge enforces cached restrictions and local expiry, suspends privileged changes and refuses unverified admissions once policy freshness expires. | Partition the service, advance the clock through both deadlines and check denial reasons and degraded status in Studio. | 82, 86 |
| MD-015 | COULD | A confinement policy can constrain destination, movement, interactions, commands and chat while retaining access to help. | Attempt escape by transfer and command, request support and verify automatic release at expiry. | 82, 87 |

## Chat and evidence

Pumpkin handles chat and commands separately in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/play/chat_message.rs` and `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/net/java/play/chat_command.rs`. Its private-message aliases are defined in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/command/commands/msg.rs`.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MD-016 | MUST | The chat pipeline preserves pinned Pumpkin message validation, secure-chat provenance and command preprocessing through filtering and delivery. | Run protocol fixtures for valid, malformed, unsigned, cancelled and decorated messages on every pin update and check the delivered representation. | 7, 83 |
| MD-017 | MUST | Public chat, direct messages, replies, party chat, clan chat and registered custom channels enforce the same applicable restrictions before any dispatch. | Exercise muted and unmuted senders through normal chat, commands including `/msg`, `/tell` and `/w`, aliases and programmatic dispatch. | 55, 82, 83 |
| MD-018 | MUST | Audience selection respects blocks in either direction, recipient preferences, membership, group mutes and visibility rules without exposing hidden identities. | Compare recipient lists and sender feedback for blocked, disguised, removed and restricted participants across servers. | 55, 83 |
| MD-019 | MUST | Versioned filters bound Unicode normalization, character folding, pattern and fuzzy comparisons, duplicate detection and per-player rate limits. | Replay multilingual, fragmented, repeated and oversized inputs and verify decisions, work limits and rule revision. | 63, 83 |
| MD-020 | MUST | Failed filter evaluation prevents unchecked delivery and records a diagnostic without leaking message text. | Force a timeout and rule error on every channel and inspect recipients, counters and logs. | 83 |
| MD-021 | MUST | Delivery records distinguish attempted, rejected, transformed and delivered messages and associate the displayed representation with its actual audience. | Cancel an attempted message, deliver one message that a rule masks and one plain message to two recipients of whom one fails, then reconstruct what each recipient saw. | 83 |
| MD-022 | MUST | A bounded rolling public-chat buffer enforces both memory and age limits with a provisional default window of 15 minutes. | Advance a virtual clock and benchmark a burst of 100 synthetic messages per second at 500 bytes each, checking early eviction under memory pressure. | 83, 99 |
| MD-023 | MUST | Private-channel capture has separate retention controls and restricts reads to authorized participants and explicitly scoped investigations. | Disable collection, enable it for one channel and attempt access from unrelated players, general support and a case investigator. | 83, 84, 90 |
| MD-024 | MUST | Preserved evidence binds source references, capture time, visibility, delivery outcome, retention and a content digest to a case. | Alter a captured object, expire the ordinary buffer and verify that integrity failures and authorized preserved records remain distinguishable. | 84, 90 |

## Reports, cases and appeals

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MD-025 | MUST | Both `/report` and the profile report action return a case reference and atomically preserve eligible event context visible to the reporter. | Race each action against eviction, inject a failed evidence write and try reporting an event from an unrelated private conversation. | 84 |
| MD-026 | MUST | An expired source leaves a report with an explicit evidence-unavailable status and no fabricated context. | Report an expired message and inspect the preserved statement, status and empty source references. | 84 |
| MD-027 | MUST | Rate limits and event-based deduplication curb repeated reports while retaining distinct statements and preventing report counts alone from imposing a sanction. | Submit a burst from repeated and independent reporters and compare cases, statements and sanctions. | 84 |
| MD-028 | MUST | A case timeline links reports, evidence, assignee, priority, staff actions, decisions, sanctions and appeals in revision order. | Reconstruct an escalated case after restart and compare the timeline with committed events and visibility rules. | 84, 85 |
| MD-029 | MUST | Claims and edits require the current case revision and return a recoverable conflict to a losing staff member. | Race two claims, retry the winner and refresh the loser to verify one assignee and no duplicate events. | 84 |
| MD-030 | MUST | Authenticated players can appeal their own sanction and view the status and reasoned outcome, including through the web while banned. | File an appeal from a banned account and deny attempts to read or appeal another player's decision. | 85 |
| MD-031 | MUST | An authorized reviewer independent of the issuer must approve an uphold, reduction or revocation and propagate any changed restrictions. An owner may take back or shorten their own decision while no appeal against it waits, and the records mark it. | Reject sole issuer approval and test all three outcomes against case history, expiry and live enforcement. | 82, 85 |
| MD-032 | COULD | A case can link a read-only incident location to a pinned map revision with access restricted to its reviewers. | Open an old incident after a map release and deny a viewer lacking case or map access. | 80, 84 |

## Staff console and live support

Pumpkin requires spectator mode and a target in the same world in `Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/command/commands/spectate.rs`. Staff transfers must therefore wait for the destination to confirm the observer's state.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MD-033 | MUST | Studio provides a live player directory, filterable public chat, report queue, case timeline and sanction editor with server-side access checks. | Use two staff roles to follow a join, report, claim and decision without reloading and compare visible fields and available actions. | 19, 84, 86 |
| MD-034 | MUST | Permission revocation terminates affected live subscriptions and prevents replay of restricted staff events from a saved cursor. | Revoke chat and case access during a stream and try to resume or download prior evidence across interfaces. | 12, 13, 86 |
| MD-035 | MUST | Spectate and teleport require a linked online staff character, current target session, approved transfer and destination acknowledgement before reporting success. | Race a target transfer, delay readiness and reject a teleport, verifying no premature camera change or success notification. | 52, 86 |
| MD-036 | MUST | Observation restores the staff character's previous location, mode, camera and visibility on exit, timeout, failure or reconnect. | Interrupt observation at each handoff stage and compare restored state and audit outcomes with the saved snapshot. | 86 |
| MD-037 | MUST | Atoll’s `/support` command lets an unmodified Java client open or resume a private conversation with Studio staff using localized, clickable replies across server changes. | Send messages in both directions, transfer the player mid-conversation and verify continuity and isolation from public chat. | 65, 87 |
| MD-038 | MUST | Support tickets enforce transitions for assignment, waiting on either party, escalation, reassignment, resolution, closure and reopening. | Race two assignments, exercise each valid transition and reject illegal transitions without changing history. | 87 |
| MD-039 | MUST | Support messages receive a durable sequence before sender acknowledgement, deduplicate retries and deliver queued messages in order after the recipient reconnects. | Disconnect both sides around acknowledgement, restart and verify queued, delivered and supported read receipts against a single ordered transcript. | 87 |
| MD-040 | MUST | Private staff notes stay outside player delivery, including notifications, history and reopened conversations. | Insert a note between public replies and inspect every player-facing surface after reassignment and reopening. `crates/atoll-ops/tests/all/appeals.rs` puts a note between an appeal and its answer, and `staff_notes_and_reasons_reach_no_outbox_fact_and_no_delivery` in `crates/atoll-ops/src/hooks/discord_tests.rs` reads every delivery. | 87, 88 |
| MD-041 | MUST | Separately rate-limited appeal and support channels remain accessible to muted or confined players and to authenticated banned players on the web. | Exhaust normal chat limits, try each restriction and verify access to help without gaining access to public chat. | 85, 87 |
| MD-042 | SHOULD | Support staff can inspect uncertain reward deliveries and initiate authorized reconciliation without duplicating an entitlement. | Interrupt a grant before confirmation and retry from a linked ticket, verifying one grant and a recorded outcome. | 87, 92 |

## Integrations, privacy and analytics

These controls implement the privacy and analytics work of step 90 in `docs/ROADMAP.md`. [AI-013 and AI-038](ai.md) govern human confirmation and remote disclosure. [Kraken](cms.md) defines shared webhook delivery behavior.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| MD-043 | SHOULD | Optional Discord notifications use the durable outbox, send only category, priority, opaque case reference and a protected Studio link by default, and surface delivery failures. | Inspect a synthetic notification, simulate rate limiting and retry exhaustion and confirm the case remains accessible locally. `crates/atoll-ops/src/hooks/discord_tests.rs` covers all three, with `Retry-After`, and Studio lists the failures under Integrations. | 67, 88 |
| MD-044 | MUST | Optional toxicity triage and case summaries run asynchronously on authorized, redacted material with no power to impose sanctions or send replies. | Embed tool instructions in player text, attempt unapproved actions and repeat the workflow with inference stalled and disabled. | 87, 89 |
| MD-045 | SHOULD | Each model suggestion includes source references, uncertainty and model version and records whether the reviewing staff member accepted it. | Review a multilingual fixture set for traceability, false positives and recorded overrides. | 89 |
| MD-046 | MUST | Every persistent source of player data registers discovery, export, erasure, retention and third-party redaction handlers, including social, support, evidence and AI-derived records. | Fail a coverage test for an unregistered store and run all handlers on a synthetic profile spanning every registered source. | 81, 90 |
| MD-047 | MUST | Privacy jobs verify account ownership, track durable progress and resume failed exports or erasures without repeating completed effects. | Submit a request for another account and restart legitimate jobs between handlers, checking progress and final receipts. | 90 |
| MD-048 | MUST | Exports omit expired information, redact other people, provide a localized machine-readable archive and remove temporary files after authenticated download access expires. | Inspect a multi-party fixture, try an unrelated account and an expired link and check storage and logs for residual access. | 90 |
| MD-049 | MUST | Erasure revokes sessions, purges eligible source and derived data, schedules backup expiry and records the reason and review date for each retention exception. | Erase a fixture with retained evidence, search indexes and restored backups and verify enforcement of deletion and exception rules. | 90, 97 |
| MD-050 | MUST | Configurable retention policies cover routine messages, preserved evidence, staff notes, audit records, exports and model annotations with reviews for protected records. | Advance a test clock past each expiry, review an active hold and remove it to confirm eventual deletion. | 90 |
| MD-051 | MUST | Studio reports player counts, queue age, unresolved cases and support response and resolution times from incremental aggregates with restricted drill-down. | Replay joins, transfers and ticket transitions and compare dashboard totals and percentiles with a known event log under two roles. | 86, 87, 90 |
| MD-052 | SHOULD | Oversight dashboards expose repeat reports, appeal outcomes, sanction reversals, filter overrides, delivery failures and authorized economy adjustments. | Reconcile each counter against a fixture with duplicate and late events and verify aggregate views exclude private text. | 90 |
