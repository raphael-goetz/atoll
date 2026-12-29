# ADR-0006 · One control executable and supervised game servers

**Status** Accepted · **Date** 2026-12-20

## Context

The first network needs a single startup command. Operators also need to replace a faulty game server while the proxy continues to serve other players. Pumpkin has an embedded lifecycle and process-wide state, including shutdown handling. See [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/lib.rs](../../vendor/pumpkin/crates/pumpkin-core/src/lib.rs) and [Pumpkin-MC/Pumpkin/tools/pumpkin-headless-client-bot/src/bot_tests/embedded_stop.rs](../../vendor/pumpkin/tools/pumpkin-headless-client-bot/src/bot_tests/embedded_stop.rs).

## Decision

Ship one `atoll` executable for the CLI, control plane, node agent, proxy with limbo, API, MCP, Kraken, pack host and Studio assets. **`atoll up`** starts those roles and the initial lobby on one machine. The same installation supplies `atoll-server`. The node agent supervises one `atoll-server` process per game instance with a selected distro. One arena process can host several matches ([ADR-0009](0009-game-authoring.md)).

1. `atoll-control` records desired groups, templates, placements and instance generations.
2. `atoll-node` reserves resources and ports, verifies artifacts, starts the assigned child and collects logs, health and exit status.
3. The child registers with its node. Only a ready, current generation contributes seats. A starting child counts toward pending capacity to prevent duplicate starts.
4. On drain, stop new admissions, move eligible players or finish matches, then report the checkpoint or discard outcome before stopping.

A second machine can enroll through the authenticated API with a scoped node token ([ADR-0005](0005-operation-registry.md)). This path is experimental. No operation publishes the executable and configuration needed to start its assigned servers. The local node uses the installed runtime.

## Consequences

Independent game restarts and resource budgets cost process memory and communication. The local control services share a failure domain. Native child processes alone do not sandbox arbitrary extensions.

## Alternatives considered

- **Run every world in the control process** saves process overhead but couples crashes, global state and upgrades.
- **Require containers or Kubernetes with Agones** gives an external scheduler control of placement but adds a required runtime. Atoll provides packaging examples only. Neither scheduling driver is planned.

## Verification

Start with `atoll up`, join through the proxy and observe the player in Studio and MCP. Stop a child unexpectedly and verify fallback, bounded replacement and rejection of its stale reports. Add a second node and reject its attempt to manage another node's child.

## Evidence

- [docs/ROADMAP.md](../ROADMAP.md), steps 14–20, 23–29, 58–60 and 97–98.
- [docs/architecture/crate-map.md](../architecture/crate-map.md).
- [docs/requirements/cloud.md](../requirements/cloud.md), CL-001–018, CL-021–023 and CL-032–037.
- [docs/requirements/platform.md](../requirements/platform.md), PL-001–005.
- [docs/requirements/runtime.md](../requirements/runtime.md), RT-007–012, RT-029–038.
