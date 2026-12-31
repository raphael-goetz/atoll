# Architecture decision records

The [architecture overview](../architecture/overview.md) shows how the decisions fit together. An accepted record defines a design commitment. Track implementation and verification separately in [docs/ROADMAP.md](../ROADMAP.md), starting at step 4. [docs/architecture/crate-map.md](../architecture/crate-map.md) owns the crate inventory and dependency rules.

## Index

| ADR | Decision | Status |
| --- | --- | --- |
| [0001](0001-rust-workspace.md) | Rust-only Cargo workspace and crate boundaries | Accepted |
| [0002](0002-pumpkin-integration.md) | Pinned Pumpkin subtree and engine hooks | Accepted |
| [0003](0003-minecraft-versions.md) | Minecraft versions and pack targets | Accepted |
| [0004](0004-storage.md) | Embedded transactions and content-addressed blobs | Accepted |
| [0005](0005-operation-registry.md) | One operation registry for every client | Accepted |
| [0006](0006-process-topology.md) | One control executable and supervised game servers | Accepted |
| [0007](0007-studio.md) | Studio in the browser with Dioxus and wgpu | Accepted |
| [0008](0008-content-releases.md) | Deterministic builds from immutable Kraken releases | Accepted |
| [0009](0009-game-authoring.md) | Rust games as per-match WebAssembly components | Accepted |
| [0010](0010-proxy-and-admission.md) | Rust proxy and authoritative seat reservations | Accepted |
| [0011](0011-ai-clients.md) | MCP agents, optional Studio assistant and human authorization | Accepted |
| [0012](0012-licensing.md) | Licensing for the platform and public libraries | Accepted |
| [0013](0013-security-and-privacy.md) | Capabilities, audit, privacy and stored secrets | Accepted |
| [0014](0014-observability.md) | Built-in tracing and metrics | Accepted |
| [0015](0015-parts-and-recipes.md) | Parts and recipes for content, behavior and Studio | Accepted |
| [0016](0016-native-bedrock.md) | Native Bedrock connections | Accepted |

## How to record a change

1. Use the next four-digit number and a short filename in lowercase with hyphens. Add a row above and link related records.
2. Start as **Proposed**. Record who must resolve any open question by role. Mark the decision **Accepted** when agreed.
3. For a replacement, add a new ADR, mark the old one **Superseded** and link both directions. Preserve the original rationale.
4. Cite the public source or Atoll document for each factual premise as `owner/repo/path`. Include step numbers or a revision where they matter. Label planned behavior and give a check a reviewer can run.

## Template

```markdown
# ADR-NNNN · Short decision title

**Status** Proposed · **Date** YYYY-MM-DD

## Context

What problem must we solve? Which constraints or observations drive the choice?

## Decision

What do we choose, which component owns it and where does its authority end?

## Consequences

What becomes easier? What cost, compatibility limit or failure mode do we accept?

## Alternatives considered

- **Option** — What does it offer and why did we pass on it?

## Verification

What observable result demonstrates the decision, including on failure?

## Evidence

- [owner/repo/path](relative-path-or-public-permalink), relevant section or revision.
```
