# Atoll roadmap: 100 steps

Mission: make Minecraft servers and networks affordable again. One free, Rust-only platform to build, run and moderate a network: a content layer on top of Pumpkin, lean server distros, proxy and cloud, the Kraken CMS, a 3D map browser, moderation and live support, and an AI-first workflow, all in one Studio web app.

How to read this: each step is one reviewable unit of work with a "done when" check. Steps inside a phase can often run in parallel; the dependency column says what must land first. Status: ✅ done · 🔄 in progress · ⬜ not started.

Review each step against its build, tests and completion check. The
[status](STATUS.md#known-issues-and-follow-ups) lists limits that still affect operators.

## Phase 1: Foundations (M1 "ready to build")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 1 | Requirements by domain | `docs/requirements/` lists numbered MUST, SHOULD and COULD requirements with verification checks and links to the relevant steps | — | ✅ |
| 2 | Style guide and design tokens | `docs/style-guide/`, `design/tokens.json`, `design/tokens.css` and `design/specimen.html` exist in a pixel game-studio style, with WCAG AA contrast listed | — | ✅ |
| 3 | Vision, principles, glossary | `docs/vision.md` states mission, personas, non-goals and cost targets; `docs/glossary.md` defines every domain term | 1 | ✅ |
| 4 | Architecture and ADRs | `docs/architecture/overview.md` covers topology, data flows and the crate map; ADRs record stack, Pumpkin strategy, storage, API, extension model and licensing | 1 | ✅ |
| 5 | Workspace skeleton | Every crate in `docs/architecture/crate-map.md` exists and `cargo check --workspace` passes; toolchain, lints, disk-friendly profiles, `AGENTS.md`, `README.md` | 4 | ✅ |
| 6 | CI | GitHub Actions define formatting, Clippy with warnings denied, tests, cargo-deny and browser WASM builds. Verify the public revision before release. | 5 | ✅ |
| 7 | Pumpkin vendored | `vendor/pumpkin` is a pinned squashed subtree with `vendor/PATCHES.md`; `atoll-pumpkin` and `atoll-wire` compile against it | 5 | ✅ |
| 8 | Server boots | `atoll-server` embeds Pumpkin through `atoll-pumpkin`, boots a void world from `atoll.toml` and accepts a client on the pinned Java version | 7 | ✅ |
| 9 | Shared foundations | `atoll-types`, `atoll-observe` and `atoll-store` v0 (redb tables, BLAKE3 blob store, outbox) with conformance tests | 5 | ✅ |
| 10 | Operation registry | `atoll-ops` defines typed operations with permissions, risk, dry-run, plan and apply; one demo operation is reachable through REST, CLI and MCP from a single definition | 9 | ✅ |

## Phase 2: Walking skeleton (M2 "`atoll up` runs a network")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 11 | Test bots | `atoll-testkit` bot logs in, receives play state, chats and moves against `atoll-server` in an integration test | 8 | ✅ |
| 12 | Auth and RBAC | Staff accounts, capabilities, scoped tokens and the audit log; every operation checks permissions | 10 | ✅ |
| 13 | API and client | `atoll-api` serves REST and WebSocket events from the registry with an OpenAPI document; `atoll-client` works natively and in WASM | 10, 12 | ✅ |
| 14 | Control plane v0 | Nodes, groups, templates and instances as desired state; operations to create and scale groups and stop instances | 13 | ✅ |
| 15 | Node agent v0 | `atoll-node` starts, stops and restarts server processes with ports, logs, budgets and health reporting | 14 | ✅ |
| 16 | Server link | `atoll-server` registers with its node, reports players, TPS and memory, and obeys drain and stop | 8, 15 | ✅ |
| 17 | Proxy v0 | `atoll-proxy` does handshake, online-mode auth, encryption, compression and Velocity-modern forwarding to `atoll-server`, using the live backend list | 8, 14 | ✅ |
| 18 | Switching and fallback | Server switching, lobby fallback on kick or crash, and a built-in limbo when no backend is free | 17 | ✅ |
| 19 | Studio v0 | Dioxus Studio with the style guide, login and a live network overview | 13 | ✅ |
| 20 | M2 demo | `atoll up` starts control, node, proxy, a lobby, Studio and MCP; an end-to-end test sees a bot join through the proxy and appear in Studio and over MCP | 11–19 | ✅ |

## Phase 3: Distros and engine hooks (M3 "lean servers")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 21 | Hooks: lifecycle and ticks | Pumpkin patches for host lifecycle, subsystem capabilities, a pre-tick command queue and tick metrics | 8 | ✅ |
| 22 | Hooks: storage policy | Read-only and copy-on-write worlds; published maps are never converted implicitly | 21 | ✅ |
| 23 | Distro framework | Cargo features plus runtime profiles; `atoll-server --distro <name>`; a capability matrix document | 21 | ✅ |
| 24 | Lobby distro | Read-only world, no mob AI, redstone or world generation, fast join | 22, 23 | ✅ |
| 25 | Arena distro | Several matches per process, template worlds, instant reset, no saving | 22, 23 | ✅ |
| 26 | Build distro | Creative, world sessions, saving, builder permissions, physics toggles | 23 | ✅ |
| 27 | Survival distro | Full simulation as far as Pumpkin supports it, with sane defaults | 23 | ✅ |
| 28 | Dev distro | Hot reload of content and games, debug overlays, profiler endpoints | 23 | ✅ |
| 29 | World instancing | Copy-on-write instances from immutable map snapshots; a small map resets in under a second | 22 | ✅ |
| 30 | Benchmarks | Commit the bot scenarios, historical memory, CPU and tick measurements for each distro and a manual regression check | 24–27 | ✅ |

## Phase 4: Content I, packs, items, blocks, UI (M4 "custom content in game")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 31 | Content model | `atoll-content` defines items, blocks, furniture, mobs, sounds, fonts, menus and scenes with stable logical IDs, validation and JSON Schema | 9 | ✅ |
| 32 | Asset pipeline | Content-addressed textures, models and sounds with bounded decoding and validation | 9 | ✅ |
| 33 | Pack compiler | Deterministic, byte-identical, multi-target packs (pinned version plus a 1.21.4 fixture), carrier allocation, merging, diagnostics | 31, 32 | ✅ |
| 34 | Pack hosting | Embedded pack host with hashes, required-pack push, full response lifecycle and live re-push | 33 | ✅ |
| 35 | Custom items | Item models and components, registry and give operations, stable IDs across saves | 33 | ✅ |
| 36 | Item behaviors | Use, hit, consume and equip hooks, cooldowns, permission checks | 35 | ✅ |
| 37 | Custom blocks | Block-state substitution with allocation pools, place, break, drops and sounds, chunk correctness tests | 33 | ✅ |
| 38 | Furniture | Display plus interaction entities, collision, rotation, persistence | 35 | ✅ |
| 39 | Fonts and HUD | Glyph allocator, measured advances, negative space, HUD layers, shader-free baseline | 33 | ✅ |
| 40 | Menus | Textured inventory menus, pagination, localization, bound to CMS data | 39 | ✅ |

## Phase 5: Content II, models, mobs, scenes (M5 "ModelEngine-class mobs")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 41 | Blockbench import | `.bbmodel` to model IR with hierarchy, cubes, UVs, textures and animations; a reference model corpus imports; unsupported features are reported | 31 | ✅ |
| 42 | Model baking | Bones become item models and atlases in the pack | 33, 41 | ✅ |
| 43 | Rig runtime | Bone hierarchy as item display entities with transforms, interpolation and per-viewer tracking | 42 | ✅ |
| 44 | Animation runtime | Keyframe sampling shared by server and Studio, easing, blending, state machines, events | 43 | ✅ |
| 45 | Hitboxes | Interaction entities, damage routing, ownership and reach validation | 43 | ✅ |
| 46 | Custom mobs | Model, stats, AI goals, drops and spawn rules from definitions | 44, 45 |✅ |
| 47 | Sounds | Custom sound events, spatial and music regions, per-player playback | 33 | ✅ |
| 48 | Scenes and cinematics | Cancellable timelines for camera paths, actors, sounds, particles and UI with per-player cleanup | 44, 47 | ✅ |
| 49 | NPCs and holograms | Text displays, skins, dialogues, click actions bound to operations and game events | 43 | ✅ |
| 50 | Content hot reload | Edit, release and see it live without restart; benchmark of 100 animated 12-bone actors seen by 50 bots | 46–49 | ✅ |

## Phase 6: Network II, routing, queues, scale (M6 "network at scale")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 51 | Routing rules | Compiled rules by host, group, player state and version, with explanations and a simulation operation | 18 | ✅ |
| 52 | Reservations | Authoritative seat reservations across lobbies and replicas, global limits, reconnect grants | 51 | ✅ |
| 53 | Queues | Network admission queue and per-mode waiting rooms in the proxy limbo, with position display | 52 | ✅ |
| 54 | Matchmaking | Party-aware modes and team sizes, optional rating, dense arena packing, allocation | 52, 25 | ✅ |
| 55 | Social core | Friends, parties, blocks, presence, cross-server invites | 17 | ✅ |
| 56 | Multi-proxy | Shared presence and session ownership, global counts, consistent routing | 52 | ✅ |
| 57 | Transfer and cookies | Edge migration, proxy replacement, reconnect, resource-pack hand-off | 56 | ✅ |
| 58 | Autoscaling | Player- and queue-driven replicas, scale to zero, warm pools | 15, 52 | ✅ |
| 59 | Multi-node scheduling | Test resource accounting, affinity and failure handling in the scheduler. Remote enrollment is experimental and assigned servers cannot start on a second machine yet. | 58 | ✅ |
| 60 | Rolling deploys | Drain by switching players, canary, rollback, zero-downtime template upgrades | 59 | ✅ |

## Phase 7: Kraken CMS (M7 "Kraken")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 61 | Kraken core | Schemas, content identity, append-only revisions, canonical digests | 9 | ✅ |
| 62 | Drafts and releases | Drafts, reviews, immutable release manifests, environments, promotion | 61 | ✅ |
| 63 | Distribution and SDK | Snapshot sync over WebSocket with acknowledgements, durable offline cache on servers and proxies, safe activation | 62 | ✅ |
| 64 | History and rollback | Semantic diffs, forward-moving restores, audit | 62 | ✅ |
| 65 | Built-in types I | Messages and i18n rich text, sidebars, tab list, MOTD and server list | 63 | ✅ |
| 66 | Built-in types II | Game configs, feature flags, NPC and menu bindings, kits and rewards | 63 | ✅ |
| 67 | Webhooks | Outbox-based delivery with retries and signatures | 62 | ✅ |
| 68 | Octopus importer | Read-only migration from Octopus with a reconciliation report | 62 | ✅ |
| 69 | Kraken in Studio | Schema designer, entry editor, review with diffs, release and promote screens | 19, 64 | ✅ |
| 70 | Kraken over MCP | Typed tools; AI edits land as drafts behind review gates | 62 | ✅ |

## Phase 8: Studio II, building and maps (M8 "build and explore in the browser")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 71 | Instances and logs UI | Group and instance pages, scaling, live console, log streaming, file browser | 19 | ✅ |
| 72 | Content editor UI | Items, blocks and furniture with live 3D preview using the shared model crate in WASM | 35, 37 | ✅ |
| 73 | Model and mob editor | `.bbmodel` upload, rig inspector, animation timeline, preview in game | 44, 72 | ✅ |
| 74 | Pack UI | Release builds, target profiles, diagnostics, pack diffs | 34 | ✅ |
| 75 | Map store | Immutable content-addressed world snapshots, Anvil import, metadata model | 22 | ✅ |
| 76 | Build tooling | Selections, masks, patterns, brushes, undo, schematics, builder permissions | 26, 75 | ✅ |
| 77 | Map releases | Spawns, regions, teams and markers; review, release, deploy to groups, rollback | 75 | ✅ |
| 78 | Mesher and tiles | Block-model meshing with pack textures including custom content; hires and lowres tiles | 33, 75 | ✅ |
| 79 | 3D map browser | WASM and wgpu viewer in Studio: streaming, camera, picking, marker editing | 78 | ✅ |
| 80 | Map diffs | Revision comparison overlays, thumbnails, share links | 79 | ✅ |

## Phase 9: Moderation, support, community (M9 "safe and supported")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 81 | Player registry | Profiles, sessions, linked accounts, privacy-preserving identifiers | 12 | ✅ |
| 82 | Sanctions | Warn, kick, mute, timed and permanent bans enforced network-wide at login, transfer and live (under one second p99) | 17, 81 | ✅ |
| 83 | Chat pipeline | Channels, filters, rate limits, delivery outcomes, evidence buffers | 82 | ✅ |
| 84 | Reports and cases | `/report`, case timeline, conflict-safe claiming, evidence preservation | 83 | ✅ |
| 85 | Appeals | Authenticated appeals, outcome rules, separation of duties | 84 | ✅ |
| 86 | Live staff console | Real-time player directory, chat stream, spectate and teleport with acknowledgement and restore | 19, 83 | ✅ |
| 87 | Live support | `/support` conversations between web and game, assignment, offline delivery, reopening | 86 | ✅ |
| 88 | Discord and webhooks | Notifications, account linking, redaction, retries | 67, 84 |✅ |
| 89 | AI moderation assist | Optional toxicity triage and case summaries; never sanctions on its own | 84 | ✅ |
| 90 | Privacy and analytics | GDPR export and erasure registry, retention, dashboards for players, queues and support | 81 | ✅ |

## Phase 10: Game SDK, AI, release (M10 "v0.1")

| # | Step | Done when | Needs | Status |
|---|---|---|---|---|
| 91 | Game host | Wasmtime component host with capabilities, budgets and hot reload; the match is the unit of execution | 23 | ✅ |
| 92 | Game SDK and stdlib | Permissive guest SDK with macros and a standard library: lifecycle, teams, kits, objectives, cooldowns, stats | 91 | ✅ |
| 93 | Example games | Two reference minigames and a lobby parkour built only on the SDK and CMS definitions, tested with bots | 92, 66 | ✅ |
| 94 | Game scaffolder | Studio, CLI and MCP go from template to build, bot test and deploy on a dev server | 93 | ✅ |
| 95 | MCP v1 | Full tool catalog, resources and prompts with plan and apply, scoped tokens and audit; tested with Claude Code and Codex | 13 | ✅ |
| 96 | Tern (Studio assistant) | Bring-your-own-key or local model; acts through operations; text to item, mob or menu drafts | 95 | ✅ |
| 97 | Operations hardening | Backups and restore, secrets, upgrades | 60 | ✅ |
| 98 | Packaging and docs | Provide personal archives for macOS and Linux, systemd units, container examples, the mdBook guide and quickstart. Publication with `cargo xtask dist --release` requires a clean checkout and [rights clearance](launch-checklist.md#before-publishing-binaries). | 20 | ✅ |
| 99 | Desktop load test and cost report | Publish [two 30-minute trials](architecture/benchmarks.md#thirty-minutes) with 100 bots in four groups on four desktop threads, including connection losses, and a [modeled hosting comparison](architecture/costs.md) | 98 | ✅ |
| 100 | Source publication and release readiness | Record the platform and library licenses, governance, contribution and security policies, and complete the applicable [launch checks](launch-checklist.md) | 99 | 🔄 |

The first step 99 run lost two connections and the second lost none. Both used a placeholder Studio bundle and
a local bot driver. No replica or node failure was simulated. The
[full VPS test](requirements/cloud.md#cl-050-single-host-fixture) remains open, including a rented VPS with at
most four virtual CPUs and 8 GiB for €20 per month or less, three 30-minute runs with 100 bots each across ten
groups, external bots, full Studio, parties, packs, rollout and rollback, tick percentiles, a separate failure
drill and saturation testing. Neither VPS sizing nor sustainable concurrency has been verified.

Step 97 uses native process supervision. The [container examples](guide/containers.md) package those
processes. Atoll has no container or Kubernetes/Agones scheduling driver
([CL-037](requirements/cloud.md#deployment-and-durable-worlds)). See
[known issues](STATUS.md#known-issues-and-follow-ups) for open work.
