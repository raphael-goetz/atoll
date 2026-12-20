# ADR-0005 · One operation registry for every client

**Status** Accepted · **Date** 2026-12-20

## Context

Studio, an operator at a terminal and an MCP agent can all request the same change. A second implementation of a permission check or default value could give one caller a different result. When a group is resized, clients need to know both when the request was accepted and when the new servers are ready ([ADR-0006](0006-process-topology.md)).

## Decision

Define every capability once in `atoll-ops` as a typed operation. Record its versioned name, input, output, errors, permissions, scope, risk level, events, retry rules and dry-run, plan and apply behavior. Generate Studio actions, schemas and documentation from the same definition. Use `atoll-types` for shared data and schemas. Domain crates implement the behavior through Rust APIs.

| Generated surface | Contract |
| --- | --- |
| `atoll-api` with axum | REST with JSON over HTTP, OpenAPI and authorized WebSocket event subscriptions |
| `atoll` CLI with clap | Commands and arguments mapped to the same typed inputs, including structured results |
| `atoll-mcp` with rmcp | Typed tools with matching schemas, plus scoped resources and prompts |

Use `atoll-client` for native and browser API access. Keep handlers thin. Check access on discovery and execution. Reads and subscriptions need no mutation approval. For changes, use the following contract.

1. **Dry-run** checks access, inputs and impact without changing domain state.
2. **Plan** produces a reviewable digest of the requester, scope, target, effects, risk, policy, expected revisions, pinned dependencies, artifacts and expiry.
3. **Apply** rechecks identity, authority, approval, expiry, revisions and verification evidence immediately before commit. Commit the change, audit, receipt and outbox together ([ADR-0004](0004-storage.md)). Return a receipt for accepted work and report later progress separately.

## Consequences

An operation change affects every client. A retry with the same scoped request ID and input returns the recorded receipt after authorization. Different input under that ID conflicts. A stale plan needs replanning.

## Alternatives considered

- **Handwritten routes, commands and tools** allow custom interfaces but multiply schema, authorization and error-mapping work.
- **A separate internal RPC contract** could specialize service traffic but would require another compatibility and policy test suite.

## Verification

Generate REST, CLI and MCP for one scale operation. Hold the actor, scope, state and clock fixed. Compare validation, denials, dry-run effects and plan digests across clients. Apply the same request twice and verify a single state change. Deny a subscription after access is revoked.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 9–14, 63, 70 and 95.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/ai.md](../requirements/ai.md), AI-001–015.
- [raphael-goetz/atoll/Cargo.toml](../../Cargo.toml), axum, clap and rmcp.
- [modelcontextprotocol/rust-sdk/README.md](https://github.com/modelcontextprotocol/rust-sdk/blob/main/README.md), Rust MCP server interfaces.
