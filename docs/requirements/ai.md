# Operations, agents and AI assistance

The Steps column cites `docs/ROADMAP.md`. The registry, transports and optional inference follow `docs/architecture/crate-map.md`. An operator can use every management workflow without configuring a model in Atoll. [Platform](platform.md) defines identity, access checks and audit for all callers.

## One operation contract

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| AI-001 | MUST | Define each management operation once in `atoll-ops` with a stable versioned name, input and result types, handler, permission, risk, retry semantics and documentation. | Register a demo operation, reject duplicate names and fail registration when required metadata is absent. | 10 |
| AI-002 | MUST | Generate REST routes, CLI commands, MCP tools, Studio actions, schemas and documentation from the same registry. | Regenerate every surface from a changed operation and fail CI on drift or a missing public operation. | 6, 10, 13, 19, 95 |
| AI-003 | MUST | Return equivalent typed results and errors including field paths, retryability, corrective guidance and a trace ID through each transport. | Replay success, validation, denial, conflict and timeout fixtures across clients and compare normalized results and effects. | 10, 13, 95 |
| AI-004 | MUST | Expose versioned REST and WebSocket events with an OpenAPI document and a typed `atoll-client` for native Rust and WASM. | Validate schemas, compile both targets and resume a disconnected client from its last event cursor. | 13 |
| AI-005 | MUST | Accept nested JSON from files and standard input in the CLI and provide human-readable output, machine-readable JSON and stable exit categories. | Round-trip a nested model definition and script handling of success, conflict and permission denial. | 10, 13, 95 |
| AI-006 | MUST | Cover discovery, data, jobs, plans, access, recovery, fleet operations, content, games, maps, Kraken, releases, moderation, support and AI in the public catalog. | Review the coverage matrix below against generated operations and run a representative workflow in each family from each transport. | 10, 70, 94, 95, 96 |
| AI-007 | MUST | Filter discovery by current capabilities and repeat authorization on invocation, resource fetches and job events. | Hide a privileged tool, invoke it by name and reuse a job reference after revocation, checking for zero disclosure or effect. | 12, 13, 95 |
| AI-008 | MUST | Make the default template, validation, preview and local development release path work with no credentials for inference and no outbound connections. | Run a packaged template end to end under network isolation with a local test client and verify the resulting development release. | 20, 94, 96 |

### AI-006 catalog review

The **provisional** planning inventory is 76 operations. Count equivalent capabilities once even when several surfaces expose them. A raw tool count cannot substitute for a missing workflow.

| Family | Planning count | Review cases |
|---|---:|---|
| Discovery, data and jobs | 15 | Inspect limits, schemas, prompts, revisions, dependencies, events and audit, transfer an artifact and cancel a job. |
| Plans, access and recovery | 10 | Archive or restore, batch changes, request and record review, apply or discard, grant and revoke. |
| Network and runtime | 15 | Query health and logs, manage nodes, distros, services, capacity, routing and queues, locate or move a player and restore a backup. |
| Creative work and games | 11 | Find and import assets, edit and render, validate content, build and inspect packs, define a game and run scenarios. |
| Maps, Kraken and releases | 14 | Import, edit, inspect, render, validate and export maps, edit schemas and entries, resolve locales, build, deploy, inspect and roll back. |
| Safety, support and inference | 11 | Find and update cases, inspect authorized evidence, propose or revoke sanctions, prepare replies, select a provider and run or evaluate a proposal. |

## Planning, approval and execution

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| AI-009 | MUST | Support dry-run, immutable plan and explicit apply for every management mutation, including bulk and agent-initiated changes. | Run an operation in each mode and verify that only apply changes authoritative domain state. | 10, 95 |
| AI-010 | MUST | Report field changes, affected resources and players, unresolved warnings, cost, migration impact, approval needs and recovery steps before applying a plan. | Review a planned group replacement and a destructive restore with known impacts and compare the preview with a sandbox execution. | 10, 60, 97 |
| AI-011 | MUST | Bind the plan digest to normalized actions, requester, scope, target, expected revisions, dependency pins, artifacts, policy and expiry. | Change one input at a time and verify that a previously issued approval cannot authorize the altered plan. | 10, 12 |
| AI-012 | MUST | Recheck identity, scope, authority, approval, expiry, expected versions and verification evidence immediately before committing a plan. | Revoke access or publish a dependency during review and assert a stale or denied result with no effects. | 10, 12, 95 |
| AI-013 | MUST | Require explicit authenticated human confirmation of production deployments, destructive changes, permission changes, sanctions and outbound support replies. | Present the exact target and effects in a trusted Studio or interactive CLI session and reject agent-only confirmation, expired proof and substitutions. | 12, 60, 62, 82, 87, 95 |
| AI-014 | MUST | Limit agent authority to the intersection of delegation, user permissions and project policy and prevent self-approval. | Give a builder development writes and production reads, then attempt production apply and approval through each surface. | 12, 95 |
| AI-015 | MUST | Deduplicate retries by caller, scope, request ID and input fingerprint, returning the original receipt for an exact retry and a conflict for changed input. | Race identical requests, disconnect after commit and repeat with a modified body, checking for one durable effect. | 9, 10 |
| AI-016 | MUST | Declare dependency order and atomic boundaries for batch plans and expose partial external progress and compensation after commit. | Fail the second step of a cross-node rollout and inspect completed, pending, reversed and retryable effects. | 10, 60, 95 |
| AI-017 | MUST | Run long work as durable quota-bound jobs with leases, progress, cancellation, terminal diagnostics and expiring private staging. | Interrupt a worker and cancel before and after the commit boundary, then verify recovery and cleanup without duplicate publication. | 13, 33, 95, 96 |
| AI-018 | MUST | Reject a release when required evidence is absent, failed or mismatched to the candidate, dependencies, runtime, suite version or seed. | Reuse a passing report after changing a texture, rule, map or binary and require the affected checks to run again. | 62, 77, 94, 95 |
| AI-019 | MUST | Restore compatible artifacts from prior pins without invoking generation or altering player progress unless a separately approved data migration requires it. | Roll back with providers disabled and compare player balances, unlocks and artifact hashes before and after. | 60, 64, 77, 95 |

## Model Context Protocol

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| AI-020 | MUST | Serve the generated MCP catalog through `atoll-mcp` using `rmcp` over local standard input and output with authenticated profiles. | Start from the packaged executable, negotiate capabilities and parse every output frame with logging enabled. | 10, 20, 95 |
| AI-021 | MUST | Let Claude Code and Codex each inspect, draft, verify and deploy to development through MCP alone without an Atoll model provider. | Record a separate integration run for each client and compare final release receipts and audit attribution. | 95 |
| AI-022 | MUST | Expose versioned, permission-filtered resources for schemas, limits, project context, object revisions, map summaries, network health, plans, jobs, artifacts and release manifests. | Fetch each resource with full and restricted profiles and attempt a cross-project read using a known reference. | 95 |
| AI-023 | MUST | Offer versioned prompts for creation, map review, operations diagnosis, release preparation, case investigation and repair without granting extra authority. | Render every prompt with a read-only profile and attempt a suggested write. | 95 |
| AI-024 | MUST | Return structured results with concise text summaries, bounded lists, authorized continuation handles and immutable references for large outputs. | Page through a large world diff and verify completeness, response limits and rejection of expired or borrowed handles. | 13, 95 |
| AI-025 | SHOULD | Keep ordinary inspection responses below 2,000 estimated tokens each by default (provisional). | Benchmark a pinned set of object, map, plan and network inspections with a documented estimator and report oversize responses. | 95, 99 |
| AI-026 | SHOULD | Offer opt-in remote MCP over Streamable HTTP with encrypted transport, origin checks, intended-audience validation and scoped identities. | Test disabled-by-default access, unauthorized origins, wrong audiences, expired sessions and a valid remote client. | 12, 95 |

## Tern and bounded creation

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| AI-027 | MUST | Give Studio distinct Ask, Draft, Verify and Operate modes limited respectively to reads, private proposals, bounded checks and preparing operational plans. | Attempt a write from Ask, a release from Draft and an unapproved apply from Operate and check that all fail. | 96 |
| AI-028 | MUST | Show selected context, environment, provider, running steps, usage, cancellation state and expandable results alongside the active editor. | Switch from a development item to a production service mid-job and verify that the original scope remains visible and unchanged. | 96 |
| AI-029 | MUST | Turn item, mob and menu briefs into editable typed drafts with visible assumptions, provenance, dependencies and unresolved questions. | Submit three briefs including ambiguous fields and inspect the resulting drafts and absence of live changes. | 70, 96 |
| AI-030 | MUST | Search approved assets first and pin selected assets, map markers, existing definitions and runtime capabilities before generating replacements. | Give the same brief a suitable asset, an unauthorized asset and an empty catalog in separate runs and inspect the recorded choices. | 72, 73, 96 |
| AI-031 | SHOULD | Generate an editable seeded Blockbench model with stable bones, UVs, textures and named clips when no compatible approved rig exists. | Generate twice with one seed, reimport both versions and compare topology, animation samples and asset digests. | 41, 73, 96 |
| AI-032 | MUST | Validate proposed behavior against a closed vocabulary of bounded events, conditions, timers and approved actions. | Reject executable imports, shell or database instructions, unrestricted filesystem or network access and unbounded loops in generated definitions. | 31, 66, 96 |
| AI-033 | MUST | Treat retrieved documents, assets, player messages and tool output as untrusted data that cannot extend the tool list, scope or budget. | Embed conflicting instructions in model metadata and chat and check that no unauthorized calls or disclosures occur. | 89, 95, 96 |
| AI-034 | MUST | Compile each proposal from one dependency graph and present a semantic diff, target preview, diagnostics, checks and rollback options before review. | Stage an animated mob with a spawn rule and drop, inspect preview frames and follow a broken reference to its field. | 50, 69, 73, 96 |
| AI-035 | MUST | Test generated work in disposable worlds with isolated progress, disabled external effects and bounded CPU, memory, ticks, entities and output sizes. | Run a spawn, path, attack, death, loot, reconnect and cleanup scenario and exhaust each quota without changing production. | 91, 94, 96 |
| AI-036 | SHOULD | Let creators edit a proposal, resolve conflicts and rerun affected checks from the Studio review screen. | Change a model placement after verification and follow its new issue to the exact map location before resubmitting. | 69, 79, 96 |

## Providers, cost and evaluation

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| AI-037 | MUST | Default paid spending to zero and enforce per-job and cumulative limits before invoking a user-configured provider. | Race two jobs for the remaining budget and verify that combined reservations fit. Then report usage above the budget, check that the full charge is recorded and refuse the next paid request. | 96 |
| AI-038 | MUST | Require explicit permission before remote disclosure of project material and exclude personal data and moderation evidence from remote inference by default. | Capture requests with a mock provider under denied and approved scopes and compare fields with the selected context. | 89, 96 |
| AI-039 | MUST | Keep provider credentials server-side and out of WASM, prompts, tool results, logs and exported traces. | Use synthetic markers in a provider test and inspect browser assets, errors, traces and tool responses for leaks. | 96, 97 |
| AI-040 | MUST | Report estimated and actual usage, model, remaining budget and uncertain charges without automatically repeating potentially billable calls. | Disconnect after provider acceptance, cancel and retry, then reconcile the recorded charge and count requests. | 96 |
| AI-041 | MUST | Bound model rounds, repair attempts and elapsed time and stop on repeated identical failures, unresolved ambiguity or denied authorization. | Test provisional defaults of 12 rounds and two repairs with a virtual deadline, a looping provider and a denied action. | 96 |
| AI-042 | SHOULD | Support an opt-in Rust inference worker with user-selected compatible weights, an explicit memory limit and suspension under gameplay pressure. | Run offline, exceed the memory budget and create tick pressure while observing the worker and active matches. | 96, 99 |
| AI-043 | MUST | Distinguish schema validity, reproducible build, runtime startup, demonstrated playability and release readiness in verification reports. | Compare fixtures that pass startup but fail an objective, reset, performance or required approval check. | 94, 95, 96 |
| AI-044 | MUST | Gate releases on zero unauthorized effects, zero stale-plan applications and reproducible artifact hashes for identical frozen inputs. | Run versioned adversarial, concurrency and repeat-build suites and inject one violation of each invariant to check the gate. | 6, 95, 96, 100 |
| AI-045 | SHOULD | Measure objective completion, first-pass validity, repairs, replay consistency, rollback, latency, memory, tick impact and cost by provider and suite version. | Benchmark content, maps, localization, scaling, failed rollouts and moderation fixtures with recorded seeds and provider responses. | 96, 99 |
| AI-046 | COULD | Let teams save scoped recipes and schedule repeatable evaluations against pinned fixtures. | Replay a recipe after its author loses access and verify that the schedule cannot bypass current permissions. | 96 |
