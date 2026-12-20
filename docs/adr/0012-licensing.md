# ADR-0012 · Licensing for the platform and public libraries

**Status** Proposed (owner confirmation pending) · **Date** 2026-12-20

## Context

Pumpkin declares `GPL-3.0-only` in [Pumpkin-MC/Pumpkin/Cargo.toml](../../vendor/pumpkin/Cargo.toml). Its core and protocol crates inherit that license. Atoll also serves authors who want to build a standalone client or game without linking the engine.

## Decision

**Proposed, pending owner confirmation at roadmap step 100.** Use the following SPDX expressions. Keep enforcing the dependency boundary in [ADR-0001](0001-rust-workspace.md) while the proposal is open.

| Scope | Proposed license |
| --- | --- |
| Everything linking Pumpkin directly or transitively, all Atoll binaries and the remaining platform crates marked GPL in the map | `GPL-3.0-only` |
| `atoll-types`, `atoll-client` and `atoll-game-sdk` | `MIT OR Apache-2.0` |

Keep the three permissive libraries free of GPL dependencies throughout their dependency trees. Use shared data types, the public API and Atoll's WIT contract at the boundary. Keep the Wasmtime host and Pumpkin adapters on the platform side.

## Consequences

The proxy and test bots use the protocol adapter and fall on the GPL side even without a direct Pumpkin dependency. A new helper used by a permissive crate needs a dependency review. Review third-party assets and notices separately before distribution. The workspace metadata records the proposal and does not constitute owner approval.

## Alternatives considered

- **GPL for every crate** simplifies the license inventory but gives standalone API and game authors no permissive SDK choice.
- **Permissive terms for the entire workspace** would disregard the upstream license of the engine and protocol code we plan to distribute.

## Verification

Compare package manifests and resolved dependencies, including optional features and native, browser and guest builds, against the crate map. Test for forbidden transitive edges. Before release, record the owner's decision, reconcile license files and notices, and update this status.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 5–7, 92, 98 and 100.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/platform.md](../requirements/platform.md), PL-036–038 and PL-041.
- [raphael-goetz/atoll/Cargo.toml](../../Cargo.toml), workspace package defaults.
- [raphael-goetz/atoll/crates/atoll-types/Cargo.toml](../../crates/atoll-types/Cargo.toml), [raphael-goetz/atoll/crates/atoll-client/Cargo.toml](../../crates/atoll-client/Cargo.toml) and [raphael-goetz/atoll/crates/atoll-game-sdk/Cargo.toml](../../crates/atoll-game-sdk/Cargo.toml).
- [Pumpkin-MC/Pumpkin/LICENSE](../../vendor/pumpkin/LICENSE) and [Pumpkin-MC/Pumpkin/assets/NOTICE.md](../../vendor/pumpkin/assets/NOTICE.md).
- [Pumpkin-MC/Pumpkin/crates/pumpkin-core/Cargo.toml](../../vendor/pumpkin/crates/pumpkin-core/Cargo.toml) and [Pumpkin-MC/Pumpkin/crates/pumpkin-protocol/Cargo.toml](../../vendor/pumpkin/crates/pumpkin-protocol/Cargo.toml), workspace license inheritance.
