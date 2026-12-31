# Crate map

Discuss changes to crate boundaries before renaming, merging or adding crates.

[ADR-0012](../adr/0012-licensing.md) defines the license column. *GPL* means
`GPL-3.0-only` and *permissive* means `MIT OR Apache-2.0`. Keep GPL dependencies
out of the three permissive libraries, including transitive dependencies.

| Crate | Kind | Responsibility | License | Links Pumpkin | Builds for WASM |
|---|---|---|---|---|---|
| `atoll-types` | lib | IDs (ULID), time, errors, shared DTOs and JSON Schemas used across every surface | permissive | no | yes |
| `atoll-ops` | lib | The operation registry: one typed definition per operation with permissions, risk level, dry-run, plan and apply. REST routes, CLI commands and MCP tools are generated from it | GPL | no | no |
| `atoll-store` | lib | Embedded storage (redb) with typed tables, content-addressed blob store (BLAKE3), outbox, migrations; PostgreSQL adapter later behind a trait | GPL | no | no |
| `atoll-auth` | lib | Staff and player identities, capabilities, scoped tokens, sessions, transactional audit log | GPL | no | no |
| `atoll-observe` | lib | Tracing, metrics, profiling hooks, benchmark scenario definitions | GPL | no | no |
| `atoll-api` | lib | HTTP transport: REST and WebSocket event streams generated from `atoll-ops`, OpenAPI document | GPL | no | no |
| `atoll-client` | lib | Typed API client for native (CLI, node, servers) and WASM (Studio) | permissive | no | yes |
| `atoll-control` | lib | Control plane: nodes, groups, templates, instances, desired state, scheduling, autoscaling, deployments | GPL | no | no |
| `atoll-node` | lib | Supervises server processes, ports, resource budgets, logs, health and draining on a node | GPL | no | no |
| `atoll-wire` | lib | Java and Bedrock packet codecs on Pumpkin, Bedrock login verification, authenticated private link and world transitions | GPL | yes | no |
| `atoll-nethernet` | lib | Bedrock HTTP signalling, persistent listener identity and WebRTC sessions on a shared UDP port | GPL | no | no |
| `atoll-proxy` | lib | Public Java and optional Bedrock listeners, sign-in, admission, routing, forwarding, switching, waiting rooms, transfers and server list | GPL | via `atoll-wire` | no |
| `atoll-routing` | lib | Routing rules, registry snapshots, seat reservations, admission, queues, party-aware matchmaking | GPL | no | no |
| `atoll-social` | lib | Friends, parties, blocks, presence, cross-server invites | GPL | no | no |
| `atoll-pumpkin` | lib | The only adapter to Pumpkin internals: host lifecycle, events, world, entity, item and pack operations | GPL | yes | no |
| `atoll-content` | lib | Content definitions (items, blocks, furniture, mobs, sounds, fonts and HUD, menus, scenes), stable logical IDs, validation, carrier allocation | GPL | no | yes |
| `atoll-model` | lib | Blockbench `.bbmodel` and Java model JSON import, model IR, animation sampler, scene timelines and baking, shared by server and Studio | GPL | no | yes |
| `atoll-pack` | lib | Deterministic multi-target resource pack compiler and the embedded pack host | GPL | no | no |
| [`atoll-part`](../../crates/atoll-part/README.md) | lib | Offline catalogue, manifest, provider, record and file checks, locks, typed page and recipe descriptions and their JSON Schemas. No engine, Kraken, guest execution or network access | GPL | no | descriptions only |
| `atoll-kraken` | lib | Kraken CMS: schemas, revisions, drafts, reviews, immutable releases, environments, distribution; `client` feature for servers and proxies | GPL | no | no |
| `atoll-import` | lib | Read-only Octopus sources and reviewed imports into Kraken development drafts | GPL | no | no |
| `atoll-world` | lib | World formats (Anvil, Pumpkin storage), immutable map snapshots, schematics, map metadata. Its build script reads the block list in `vendor/pumpkin/assets` as data, without a dependency on the engine | GPL | no | no |
| `atoll-build` | lib | Creative project sessions, bulk edits with undo, builder commands and permissions, physics profiles and saved checkpoints. `atoll up` hosts them | GPL | via `atoll-pumpkin` | no |
| `atoll-mapgen` | lib | Block-model meshing with resource-pack textures, hires and lowres LOD tiles, thumbnails | GPL | no | no |
| `atoll-mapview` | lib | 3D map renderer for Studio (wgpu on WebGPU with WebGL2 fallback) | GPL | no | yes |
| `atoll-moderation` | lib | Cases, sanctions, appeals, reports, chat filtering and evidence, live support conversations, privacy export and erasure registry | GPL | no | no |
| `atoll-chat` | lib | Channel policy, message filtering, rate limits, delivery decisions and evidence buffers | GPL | no | no |
| `atoll-game-sdk` | lib | Guest SDK for games, match steps and network services compiled to WASM components, WIT bindings, macros and standard game primitives | permissive | no | yes (wasip2) |
| `atoll-game-host` | lib | Wasmtime component host: matches as the unit of execution, capabilities, budgets, hot reload | GPL | no | no |
| `atoll-testkit` | lib | Headless bot clients, virtual clock, scenario runner, load tests | GPL | via `atoll-wire` | no |
| `atoll-mcp` | lib | MCP server (rmcp) generated from `atoll-ops`: tools, resources, prompts | GPL | no | no |
| `atoll-ai` | lib | Optional model providers (bring your own key, local models), context for Tern, the Studio assistant, AI content pipelines | GPL | no | no |
| `atoll-ui` | lib | Dioxus component library implementing the style guide and design tokens; defines `ASSISTANT_NAME`, the display name of Tern, the Studio assistant | GPL | no | yes |
| [`atoll-tide`](../../crates/atoll-tide/README.md) | lib | Pixel and voxel renderer, palette, lighting and sprites shared by native and browser builds | GPL | no | yes |
| [`atoll-voyage`](../../crates/atoll-voyage/README.md) | lib + bins | Site scenes, sound, browser controls and guide search. The native `look` tool previews scenes and renders the banner | GPL | no | yes (library, `voyage-tools` and `voyage-reader`) |
| `atoll-site` | bin | Native Dioxus renderer for the [static site](../development/site.md). Builds HTML, Voyage stills and the press kit. `cargo xtask site` adds the browser modules | GPL | no | no |
| `atoll-studio` | bin | Studio web app (Dioxus, client-side WASM), served as static assets by `atoll` | GPL | no | yes |
| `atoll` | bin | The single executable: CLI, `atoll up` all-in-one mode, control plane, node supervisor, proxy, API, MCP, Kraken, Studio assets | GPL | via proxy | no |
| `atoll-server` | bin | Game server runtime: Pumpkin plus content runtime, game host and distro features | GPL | yes | no |
| `xtask` | bin | Development automation in Rust (`cargo xtask ...`) | GPL | no | no |

## Rules

- `vendor/pumpkin` is a squashed git subtree of upstream Pumpkin at a pinned revision. It is excluded from the workspace; crates use it through path dependencies. Only `atoll-wire` and `atoll-pumpkin` may depend on Pumpkin crates directly (plus the Pumpkin plugin SDK crates, which are permissive). Every change inside `vendor/pumpkin` is one concern per commit and is logged in `vendor/PATCHES.md`.
- Everything is Rust. The only non-Rust files allowed are Markdown, TOML/JSON/YAML config, CSS generated from design tokens, WIT interface files, and static assets.
- The game and service WIT contracts live in `crates/atoll-game-sdk/wit`. Hosts and guests share the same files. Current reference games live in `crates/atoll-game-sdk/examples`. [Example parts](../../examples/parts/beacon-quests/README.md) live outside the workspace in `examples/parts` and use the public SDK. See [ADR-0015](../adr/0015-parts-and-recipes.md).
- `packaging/` holds release configuration and assets only: systemd units, sysusers and environment templates, container build files (Dockerfiles, compose), archive documentation and license texts. No scripts; install steps are documented in `docs/guide/installation.md`, and archives are built by `cargo xtask dist`. `run:` steps inside `.github/workflows` YAML are the only shell allowed.
- Domain crates are transport-agnostic: they expose Rust APIs; `atoll-ops` registers operations; `atoll-api`, `atoll-mcp` and the CLI only translate.
- The default deployment needs no external database, broker, container runtime or paid service.
