# Platform and Studio

The Steps column cites `raphael-goetz/atoll/docs/ROADMAP.md`. `raphael-goetz/atoll/docs/architecture/crate-map.md` defines the workspace, shared services and licensing boundaries. These requirements apply across the product, including administrative commands issued in game. [Operations](ai.md) defines the common mutation protocol. [Cloud](cloud.md) owns placement, secret storage, recovery and cost measurements.

## One installation and a free default

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| PL-001 | MUST | Ship a single executable that runs `atoll up` on one machine with one writable data directory and supplies the server runtime and compiled Studio assets without a second installation. | Start from the release file and an empty directory on clean Linux and macOS machines, then verify the initial lobby and browser app are available. | 4, 20, 98 |
| PL-002 | MUST | Support the complete local workflow on existing hardware for zero additional license fees, hosting contracts or mandatory subscriptions. | Run with no external database, broker, container daemon, cluster, search service, JVM server, managed storage or model provider and inventory every required service and charge. | 3, 20, 98, 99 |
| PL-003 | MUST | Start control, the local node, proxy with limbo, lobby, API, Studio and MCP together and expose the same live session to authorized clients. | Join a bot through the public entry path, observe it in Studio and MCP and verify both clear the session after disconnect. | 11, 17, 18, 19, 20 |
| PL-004 | MUST | Run Kraken, automatic pack building and hosting, moderation, map browsing and game authoring in the same default installation. | Create and publish a definition, load the pack, browse a map, finish a game, open support and recover saved state after restart. | 34, 63, 79, 87, 94, 98 |
| PL-005 | MUST | Keep the same network identities, operation contracts and release identifiers when adding a remote node or moving a workload back to the original host. | Place a previously local group on a second node, drain it back and compare the manifest, permissions and player records. | 14, 59, 60 |
| PL-006 | MUST | Support the standard client for the pinned Java release with no required client modification for baseline play, reference games or support. | Complete a join, pack application, game, report and support conversation on an unmodified client. | 8, 34, 87, 93 |
| PL-007 | MUST | Disable external telemetry, automatic update checks and third-party integrations by default and disclose network access required for enabled features. | Inspect outbound traffic on startup, local authoring and public login, separating account authentication from optional traffic. | 8, 17, 98 |

The distribution is one user-facing executable. The node can start supervised `atoll-server` children as described in `raphael-goetz/atoll/docs/adr/0006-process-topology.md`. Local operation still uses hardware, power and connectivity. [CL-050 and CL-051](cloud.md) define the rented-host test and cost comparison.

## Workspace, interfaces and storage

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| PL-008 | MUST | Implement all Atoll application logic, game code, build automation, services and browser code in Rust, with non-code assets, configuration, WIT, documentation and generated CSS allowed by the crate map. | Review source and dependency inventories, identify transitive native components and reject an additional application language or required runtime. | 4, 5, 6, 19, 92 |
| PL-009 | MUST | Maintain one Cargo workspace matching the fixed crate names, build targets and responsibilities with a pinned toolchain, shared lints and disk-conscious development profiles. | Compare Cargo metadata with the crate map and run `cargo check --workspace` from a clean checkout following the contributor instructions. | 4, 5 |
| PL-010 | MUST | Keep business rules in transport-independent Rust APIs with all management clients using the registered operations. | Review the dependency graph and trace one authorized and one denied action from each adapter to the same domain handler. | 4, 10, 13, 95 |
| PL-011 | MUST | Provide shared ULID-based Atoll identifiers, time representations, typed errors, DTOs and JSON Schemas through `atoll-types` while retaining native Minecraft identity formats at their boundaries. | Round-trip identifiers, timestamps and errors between native and WASM clients and reject mismatched resource types. | 9, 13, 81 |
| PL-012 | MUST | Store typed metadata in embedded redb tables and immutable large objects in a BLAKE3-addressed store with atomic, verified publication. | Write the same bytes twice, interrupt staging and corrupt one object, checking deduplication and rejection of incomplete reads. | 9 |
| PL-013 | MUST | Version storage schemas and make migrations restartable with an explicit compatibility or restore path for every upgrade. | Interrupt a migration, resume it and compare records with a clean upgrade before exercising the documented recovery path. | 9, 97 |
| PL-014 | MUST | Commit a managed state change, its receipt, audit record and durable outgoing events in the same transaction. | Inject failures before and after commit and inspect all four records, including recovery when notification delivery fails. | 9, 10, 12 |
| PL-015 | MUST | Deliver committed events from a recoverable outbox with stable identities, bounded retries, consumer deduplication and visible persistent failures. | Crash after delivery but before acknowledgement, restart and verify one consumer effect and a diagnostic for a permanently failing destination. | 9, 13, 67 |
| PL-016 | MUST | Keep one authoritative embedded store owner and route concurrent local clients through authenticated operations. | Race control startup with CLI and MCP writes and verify a single writer, consistent receipts and safe rejection of an untrusted caller. | 9, 10, 20 |
| PL-017 | SHOULD | Support optional storage adapters through the same transactional interface and conformance suite as the embedded implementation. | Run crash, concurrency, migration, authorization and delivery fixtures against each enabled adapter. | 4, 9, 97 |
| PL-018 | MUST | Provide structured tracing, metrics, profiling controls and repeatable benchmark scenarios through `atoll-observe` with bounded retention. | Correlate a join and deployment across components under log pressure and verify retained size and metric label limits. | 9, 16, 30, 71 |

## Identity, security and audit

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| PL-019 | MUST | Support local staff accounts with a protected first-owner setup and separate staff, player, service and delegated agent identities. | Bootstrap an empty installation, reject a second bootstrap and attempt to use each identity as another type. | 12, 19, 81 |
| PL-020 | MUST | Enforce deny-by-default role and capability checks scoped by tenant, network, project, environment, operation and resource wherever applicable. | Run the same allowed and denied fixtures from Studio, game commands, API, CLI and MCP, including known references outside the caller’s scope. | 12, 13, 95 |
| PL-021 | MUST | Issue scoped expiring sessions and tokens with explicit audience, rotation, revocation and immediate invalidation of access no longer granted. | Advance time, rotate a service identity and remove a role during a stream and a pending mutation, then attempt replay. | 12, 13, 95 |
| PL-022 | MUST | Authenticate and encrypt cross-machine management traffic and keep management listeners private until an operator explicitly exposes them. | Inspect default bindings and reject anonymous, wrong-peer and plaintext remote control attempts while testing a valid enrolled node. | 12, 13, 15, 59 |
| PL-023 | MUST | Validate request origin and session binding for browser mutations and subscriptions and enforce payload, rate and concurrency limits. | Exercise cross-origin requests, forged session actions, oversized uploads and slow subscribers while a legitimate client remains responsive. | 12, 13, 19 |
| PL-024 | MUST | Record actor, delegation, action, scope, target, time, reason, correlation ID, redacted before and after digests, approval and outcome for each accepted mutation as applicable. | Trace an edit through review, application and failed reconciliation and reconstruct who approved what from the audit trail. | 9, 12, 64 |
| PL-025 | MUST | Audit authorization failures and sensitive reads and restrict inspection, export and retention administration of the audit history to distinct capabilities. | Attempt a denied export and an authorized evidence read and verify protected, append-only records for both under the retention policy. | 12, 84, 90 |
| PL-026 | MUST | Redact credentials, personal identifiers and protected content from diagnostics, metric labels, public errors and routine audit payloads. | Inject synthetic markers through each transport and inspect traces, crash reports, downloads and client errors for disclosure. | 9, 12, 71, 90, 97 |
| PL-027 | SHOULD | Allow teams to enable an external identity provider while retaining local operation and explicit role mapping. | Test sign-in with an unmapped role, a revoked identity and an unavailable provider and verify local recovery access. | 12, 19 |

## Studio and accessibility

The acceptance thresholds and interaction patterns follow `raphael-goetz/atoll/docs/style-guide/README.md`, `raphael-goetz/atoll/docs/style-guide/components.md` and `raphael-goetz/atoll/design/tokens.json`. These are design criteria. Accessibility must be verified in the running product.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| PL-028 | MUST | Serve one Dioxus/WASM Studio using shared `atoll-ui` components and generated design tokens for login, live operations, authoring, review and staff workflows. | Build the browser target and navigate between those workflows without a second frontend runtime or separate sign-in. | 2, 19, 69, 71, 86, 96 |
| PL-029 | MUST | Show the active network, environment, connection state and affected scope before an operator confirms a consequential action. | Switch environments while a confirmation is open and verify that the action cannot silently target the new selection. | 19, 60, 69, 86 |
| PL-030 | MUST | Meet the Studio WCAG 2.2 AA target with at least 4.5:1 text contrast and 3:1 required graphical contrast under the design guide. | Recompute unrounded token ratios, review the specimen and test rendered controls in dark, light and forced-color modes. | 2, 19, 98 |
| PL-031 | MUST | Make every action keyboard-operable with visible focus, logical order, dialog focus return, canvas escape and alternatives to dragging. | Complete login, scaling, map-marker placement, draft review and a support reply without a pointing device. | 2, 19, 69, 71, 79, 87 |
| PL-032 | MUST | Expose accessible names, values, selection, progress, field errors and status changes with equivalents for color-only cues, charts and visual previews. | Use a screen reader to locate an error, inspect chart samples in a table and edit a selected map coordinate. | 2, 19, 72, 79, 90 |
| PL-033 | MUST | Support 200% text sizing and 320 CSS pixel layouts with usable controls at least 32 pixels square on desktop and 44 on coarse pointers. | Review login, long translated labels, tables, dialogs and editor controls at each size and pointer setting. | 2, 19, 98 |
| PL-034 | MUST | Honor reduced motion in CSS and Rust render loops and let users pause live updates without losing their reading position. | Disable motion during a preview, navigate a paused log and check that screen readers receive grouped updates without per-tick announcements. | 2, 19, 71, 73, 79, 86 |

## Build, licensing and release evidence

Pumpkin declares its workspace license in `Pumpkin-MC/Pumpkin/Cargo.toml`, with inheritance in `Pumpkin-MC/Pumpkin/crates/pumpkin-protocol/Cargo.toml`. Review `Pumpkin-MC/Pumpkin/LICENSE`, `Pumpkin-MC/Pumpkin/crates/pumpkin-plugin-api/Cargo.toml` and `Pumpkin-MC/Pumpkin/assets/NOTICE.md` separately. The crate map gives the working license split pending owner confirmation at step 100.

| ID | Priority | Requirement | Verified by | Steps |
|---|---|---|---|---|
| PL-035 | MUST | Gate changes on formatting, Clippy with warnings denied, tests, cargo-deny, browser WASM builds and guest-target checks in CI. | Review a green main-branch run and introduce one controlled failure for each gate to verify detection. | 5, 6, 92 |
| PL-036 | MUST | Apply the crate map’s GPL-3.0-only distribution boundary to Pumpkin-linked code and binaries and prepare corresponding source, patch history, build instructions and notices. | Review a release archive against its source revision, dependency licenses and reproducible build instructions before distribution. | 4, 7, 98, 100 |
| PL-037 | MUST | Keep `atoll-types`, `atoll-client` and `atoll-game-sdk` permissive and free of direct or transitive GPL dependencies across supported feature sets. | Walk resolved dependency graphs for native, browser and guest builds and test rejection of an indirect GPL dependency. | 4, 5, 6, 92, 100 |
| PL-038 | MUST | Record provenance, license and redistribution permission for packaged assets, generated game data and optional model weights and exclude unapproved material. | Review the asset inventory and build a release with a deliberately unapproved fixture to confirm exclusion or a blocking diagnostic. | 7, 32, 96, 98, 100 |
| PL-039 | MUST | Publish Linux and macOS single-binary releases, optional systemd units and container images, and an mdBook quickstart covering local startup, upgrade and recovery. | Follow the quickstart on clean hosts, run each packaging smoke test and verify the default installation needs none of the optional packaging. | 97, 98 |
| PL-040 | MUST | Maintain a public-safe requirements index, vision, glossary and architecture decisions that identify scope, users, non-goals, cost targets and component boundaries. | Review every roadmap step against the ID index, check defined terms and reconcile architectural choices with the crate map. | 1, 3, 4 |
| PL-041 | MUST | Obtain owner confirmation of the final license set and publish governance, contribution, vulnerability reporting and launch documents before the public release. | Review the recorded decision, packaged notices, contributor instructions and completed launch checklist against the acceptance and cost report. | 99, 100 |
