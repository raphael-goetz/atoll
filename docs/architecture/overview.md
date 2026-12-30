# Atoll architecture

Atoll puts network management, the player proxy and content publishing on one machine. Game servers run as supervised children. That lets an operator restart a lobby independently and run several matches in one arena process. Keep game servers on the local machine. Remote node enrollment is experimental.

This is the **target architecture**. [docs/ROADMAP.md](../ROADMAP.md) tracks delivery. Step 20 tests the first complete path with a bot joining through the proxy and appearing in Studio and MCP. The [decision index](../adr/README.md) records the trade-offs. The [glossary](../glossary.md) defines the terms used here.

[Runtime](#runtime-topology) · [Data ownership](#data-ownership) · [Protocols](#protocols) · [Content release](#content-release-flow) · [Player join](#a-player-joins-through-the-proxy) · [MCP operation](#an-mcp-operation-reaches-the-control-plane) · [Failures](#failure-handling) · [Scaling](#from-one-machine-to-many)

## Parts and recipes

The [parts contract](../adr/0015-parts-and-recipes.md) connects a content
type, its behavior, durable state and a Studio page in one folder. Today
`atoll part check examples/parts/beacon-quests` checks that folder offline.
It reports which host features are still missing. A successful check grants
no rights and starts no code.

In the planned installation, the host locks the exact files and versions,
compiles connections off the tick thread and indexes subscriptions. A game
runs for one match. A network service starts only when called. It sees an
authenticated event, pinned definitions and its own permitted state. It
proposes conditional writes and effects. The host checks them and commits
receipts, audit and outbox with the changes. Content restores leave those
records alone. Authorized clients can resume redacted events from a cursor.

Studio loads permitted navigation first and a page description on demand.
The host registers each contributed operation under its own name with the
same checks as built-in operations. Reserve three places for future recipes.
Release placement follows verification and precedes deployment. Matchmaking
facts and ranking feed the seat allocator. Staff stages and escalation
surround protected case decisions. The host retains authority over
deployments, seats and enforcement.

## Runtime topology

```mermaid
flowchart TB
    Staff["Studio or CLI"] --> API
    Agent["External agent"] --> MCP
    Player["Java client"] --> Edge
    subgraph App["atoll up · one control process"]
        API["REST and WebSocket API"] --> Ops["Operations and authorization"]
        MCP["MCP server"] --> Ops
        Ops --> Control["Control plane"]
        Ops --> CMS["Kraken and pack host"]
        Edge["Proxy and limbo"] --> Routing["Routing and reservations"]
        Control -->|assignments| Node["Node agent"]
        Control -->|ready replicas| Routing
        Control --> Store["Embedded store"]
        CMS --> Store
        Routing --> Store
    end
    Store --> Disk[("Local redb and blobs")]
    Node -->|supervise| Game["atoll-server processes"]
    Edge <-->|Java protocol| Game
    CMS -->|release snapshots| Game
```

`atoll up` starts the local roles and has the agent launch a lobby. The distribution supplies the server runtime and compiled Studio assets. One installation and a writable data directory suffice. The default setup requires no external database, broker, container service or model provider. See [ADR-0004](../adr/0004-storage.md), [ADR-0006](../adr/0006-process-topology.md) and [docs/requirements/platform.md](../requirements/platform.md), PL-001–007.

### Process and crate boundaries

[docs/architecture/crate-map.md](crate-map.md) is the authoritative per-crate reference for responsibilities, build targets, licenses and allowed dependencies. The following boundaries show how the crates work together.

1. **Management.** Studio, CLI and MCP share typed operations. Domain crates implement the rules. `atoll-control` compares desired assignments with reports from `atoll-node`. Before spawning a child, the node reserves a port, working directory and resource budget and verifies the release.
2. **Simulation.** Each `atoll-server` uses a distro for its role, such as lobby, arena, build, survival or development. A distro combines compiled features with a runtime profile. Only `atoll-pumpkin` adapts Pumpkin internals. `atoll-wire` isolates the Java protocol used by the proxy, limbo and bots. A child becomes ready after authenticated registration, endpoint checks, world and content initialization and successful ticks.
3. **Games.** A match owns a roster, timers, a world view and a Wasmtime guest. Multiple matches can share one arena process with separate copy-on-write overlays. The game host checks guest effects and budgets. The node manages the process, while the host manages matches.
4. **Browser.** `atoll-studio` runs as Dioxus 0.7 WASM with `atoll-ui` components. The browser shares model sampling with the server and renders streamed map tiles in `atoll-mapview` using wgpu on WebGPU or WebGL2.

These boundaries follow [ADR-0001](../adr/0001-rust-workspace.md), [ADR-0002](../adr/0002-pumpkin-integration.md), [ADR-0007](../adr/0007-studio.md) and [ADR-0009](../adr/0009-game-authoring.md). [ADR-0012](../adr/0012-licensing.md) explains how the client libraries and guest SDK stay independent of GPL code.

## Data ownership

A domain authorizes changes to its own records. `atoll-store` supplies the shared transaction, migration, blob and outbox mechanisms. Only the authoritative control installation opens the embedded store. Other processes use operations and verified local caches. See [docs/requirements/platform.md](../requirements/platform.md), PL-010–017, and [ADR-0013](../adr/0013-security-and-privacy.md).

| Data | Authority | What other components may use |
| --- | --- | --- |
| Nodes, groups, templates, desired replicas and placements | `atoll-control` | The agent reconciles assignments for its own node and generation. |
| Child processes, ports, resource use and observed health | `atoll-node` with reports from `atoll-server` | Control and routing use current observations. A heartbeat cannot allocate a seat. |
| Authenticated connection, session ownership and admission | `atoll-proxy` holds the connection. `atoll-routing` coordinates ownership, queues, reservations and occupancy. | [`atoll-social`](../../crates/atoll-social/README.md) manages friends, parties, blocks and visible presence. A presence lookup grants no seat. |
| Identities, capabilities, credentials, sessions and audit | `atoll-auth` | Callers receive scoped access. Revocation also stops affected event streams. |
| Cases, evidence, sanctions, appeals and support conversations | `atoll-moderation` | Enforcement uses the effective restriction. Evidence reads require separate authority. Each data owner registers privacy handlers here. |
| Authored schemas, revisions, reviews, game definitions and environment heads | `atoll-kraken` | Compilers consume frozen inputs. Servers and proxies cache authorized released snapshots. |
| World snapshots, metadata and working edits | `atoll-world` owns immutable snapshots. `atoll-build` journals edits in a writable workspace. | [Map preview jobs](map-preview-jobs.md) use `atoll-mapgen` to derive replaceable [tiles and thumbnails](map-tiles.md). A persistent world has one active writer. |
| Live match state and guest resources | `atoll-game-host` | A guest uses scoped handles. The host checks ownership and roster before accepting a result. |
| Player profiles, progress and rewards | The player registry links identities and profiles. The host validates settlement through typed persistence operations. | Commit the result, statistics, grants and receipt together. Retrying a result cannot grant a second reward. |

Kraken owns authored definitions. Live capacity, player progress, sanctions and evidence stay with their respective domains. See [docs/requirements/cms.md](../requirements/cms.md), KR-001, [docs/requirements/moderation.md](../requirements/moderation.md), MD-001–009, and [docs/requirements/gameplay.md](../requirements/gameplay.md), GM-028–032.

## Protocols

| Boundary | Contract |
| --- | --- |
| In-process calls | Typed Rust APIs and shared `atoll-types` data. Local calls enforce the same capabilities as remote calls. |
| Studio, CLI, services and nodes | `atoll-api` uses axum to serve REST with JSON over HTTP, OpenAPI and authorized WebSocket events. Native and browser callers use `atoll-client`. Authenticate and encrypt cross-machine traffic. |
| External agent to control plane | Model Context Protocol (MCP) tools, resources and prompts via `atoll-mcp` and rmcp. Local clients use authenticated profiles over standard input and output. |
| Control, node and child | Scoped node tokens authorize assignments and reports over the same API. A child authenticates its local registration, reports its generation, release, players, tick rate and memory, and acknowledges drain, save and stop. |
| Player, proxy and backend | Java Edition 26.4.1, protocol 779, with Velocity modern forwarding on backend login. The initial resource-pack format is 104 ([ADR-0003](../adr/0003-minecraft-versions.md)). |
| Kraken, consumers and players | Ordered WebSocket snapshots and changes with acknowledgements. HTTP serves immutable artifacts by digest. Minecraft pack responses carry the UUID of the pushed layer, unique on the connection. |
| Game and host | Rust guests use `atoll-game-sdk` and versioned WIT imports. Only granted host functions are available. |

The operation and trust contracts are in [ADR-0005](../adr/0005-operation-registry.md), [ADR-0010](../adr/0010-proxy-and-admission.md), [ADR-0011](../adr/0011-ai-clients.md) and [ADR-0013](../adr/0013-security-and-privacy.md). Server registration and acknowledgements follow [docs/requirements/cloud.md](../requirements/cloud.md), CL-008–018.

## Content release flow

```mermaid
flowchart TD
    Draft["Kraken draft and review"] --> Freeze["Freeze revisions, assets and target"]
    Freeze --> Build["Validate, allocate carriers and bake models"]
    Build --> Pack["Resource pack"]
    Build --> Reg["Registries and mappings"]
    Build --> Def["Runtime definitions"]
    Pack --> Verify["Verify all artifacts and digests"]
    Reg --> Verify
    Def --> Verify
    Verify -->|valid| Promote["Commit manifest, head, audit and outbox"]
    Verify -->|invalid| Keep["Keep current release"]
    Promote --> Sync["Proxies and servers stage the snapshot"]
    Sync -->|compatible| Activate["Activate at the declared boundary and acknowledge"]
    Sync -->|rejected| Report["Report failure and keep last compatible snapshot"]
```

Kraken freezes an immutable release. `atoll-content` validates permanent IDs and allocations, `atoll-model` bakes models and `atoll-pack` produces deterministic target-specific packs. Publish only after every artifact is durable and the environment's expected generation still matches. Rollback promotes a retained manifest under a new generation.

Publication, runtime activation and client readiness are distinct. A server may stage a release while a match finishes on its old one. For a required pack, the player must report successful application before dependent visuals appear. See [ADR-0008](../adr/0008-content-releases.md), [docs/requirements/cms.md](../requirements/cms.md), KR-012–029, and [docs/requirements/content.md](../requirements/content.md), CT-007–021.

## A player joins through the proxy

```mermaid
sequenceDiagram
    participant P as Java client
    participant E as Proxy
    participant R as Routing
    participant S as Game server
    P->>E: Handshake and online login
    E->>E: Authenticate and negotiate encryption and compression
    E->>R: Check ownership, sanctions, route and capacity
    alt Policy denies admission
        R-->>E: Denied
        E-->>P: Explain and disconnect
    else Eligible
        opt No compatible seat is ready
            R-->>E: Queue ticket
            E-->>P: Limbo and queue position
            E->>R: Retry when eligible capacity opens
        end
        R-->>E: Expiring reservation for this generation
        E->>S: Backend login with Velocity modern forwarding
        S->>R: Validate reserved player and generation
        R-->>S: Confirm valid hold
        opt Required pack has changed
            E-->>P: Offer pack for the pinned release
            P->>E: Confirm successful application
            E->>S: Required pack set ready
        end
        S->>R: Confirm arrival against the reservation
        R->>R: Convert held seats to occupancy once
        R-->>E: Admission confirmed
        E-->>P: Enter play
    end
```

Hold all party seats together. If a pack fails or times out, withhold play on that destination. On a known failure release the hold. If arrival is uncertain, reconcile the reservation before trying a new destination. A forwarded identity alone never grants admission. See [ADR-0010](../adr/0010-proxy-and-admission.md) and [docs/requirements/network.md](../requirements/network.md), NW-008–039.

## An MCP operation reaches the control plane

This example deploys a new template revision to a production group. An external agent can prepare the change. A human must authorize the exact plan through a trusted surface.

```mermaid
sequenceDiagram
    participant A as MCP client
    participant M as atoll-mcp
    participant O as Operations and auth
    participant C as Control plane
    participant N as Node agent
    A->>M: Dry-run and plan the rollout
    M->>O: Typed request and delegated identity
    O->>C: Check access and resolve current revisions
    C-->>O: Targets, effects and expected generations
    O-->>M: Plan digest and approval requirements
    M-->>A: Reviewable plan
    Note over O,C: Authorized human confirms the digest in Studio or CLI
    A->>M: Apply plan with request ID
    M->>O: Recheck authority, approval and expiry
    O->>C: Apply if revisions still match
    C->>C: Commit desired state, audit, receipt and outbox
    C-->>O: Accepted
    O-->>M: Receipt
    M-->>A: Track progress by operation ID
    C->>N: Reconcile the new assignment
    N-->>C: Report readiness or failure
```

`atoll-ops` rejects stale plans and unauthorized requests before committing a change. A retry of an identical authorized request returns the prior receipt. A receipt confirms acceptance. Readiness follows the node's report. The optional `atoll-ai` assistant, Tern, has the same limits. See [ADR-0005](../adr/0005-operation-registry.md), [ADR-0011](../adr/0011-ai-clients.md) and [docs/requirements/ai.md](../requirements/ai.md), AI-009–026.

## Failure handling

| Failure | Expected behavior | Contract |
| --- | --- | --- |
| Child crashes or fails to start | Remove its seats, try an eligible lobby or limbo for displaced players, retry with backoff and quarantine repeated failures. | [ADR-0006](../adr/0006-process-topology.md), [ADR-0010](../adr/0010-proxy-and-admission.md) |
| Node or admission authority becomes unreachable | Exclude stale nodes. Preserve established play where possible. Suspend new ownership and seat commitments without the authority. Reconcile generations before replacing children. | NW-027–029, CL-017–018 |
| Persistent world loses its writer | Prevent the old generation from writing before takeover. Require a verified checkpoint and compatibility check. | CL-034–036 |
| Content update is missed or corrupt | Replay after the last generation or fetch a fresh snapshot. Keep the last compatible cache and show its age. Withhold readiness if required policy or content is unavailable. | KR-021–029 |
| Audit commit or event delivery fails | Abort the mutation on audit failure. After commit, retry outbox delivery by stable event ID. | [ADR-0004](../adr/0004-storage.md), [ADR-0013](../adr/0013-security-and-privacy.md) |
| Guest traps or exceeds its budget | Stop that match, release its resources and keep sibling matches running. | [ADR-0009](../adr/0009-game-authoring.md) |
| Telemetry falls behind | Bound queues, report gaps and keep simulation running. `atoll-observe` provides local tracing and metrics and can render them as Prometheus text. No process serves that text over the network yet. | [ADR-0014](../adr/0014-observability.md) |

Requirement IDs above refer to the linked [network](../requirements/network.md), [cloud](../requirements/cloud.md) and [Kraken](../requirements/cms.md) contracts.

## From one machine to many

See [Replica scaling](autoscaling.md) for policy configuration, automatic placement and safe retirement.

1. **Use one host first.** Run the lobby, proxy and local services together. Measure tick times, startup cost, memory, reservations and queue age with `atoll-testkit` before increasing capacity.
2. **Fit more work on that host.** Select lean distros and share arena processes. Count occupied, reserved, queued and warm demand once each. Keep starting replicas out of routing. Let idle groups reach zero and use limbo while they restart.
3. **Remote enrollment is experimental.** An agent on a second machine can enroll with a scoped identity and receive assignments. No operation publishes the server executable and configuration it needs, so those assignments fail. Use the [local node](../../crates/atoll-node/README.md#integrated-node) for playable servers.

The design keeps one control authority and the same API as hosts are added. A future PostgreSQL adapter must pass the same storage tests. The [container examples](../guide/containers.md) package Atoll processes. The node only supervises native processes. Atoll has no container or Kubernetes/Agones scheduling driver.

See [docs/requirements/cloud.md](../requirements/cloud.md), CL-019–037, and [docs/ROADMAP.md](../ROADMAP.md), steps 20, 23–30, 52–60, 97 and 99.
