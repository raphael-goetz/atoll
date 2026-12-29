# ADR-0012 · Licensing for the platform and public libraries

**Status** Accepted · **Date** 2026-12-29

## Context

Pumpkin declares `GPL-3.0-only` in [Pumpkin-MC/Pumpkin/Cargo.toml](../../vendor/pumpkin/Cargo.toml). Its core and protocol crates inherit that license. Atoll also serves authors who want to build a standalone client or game without linking the engine.

## Decision

The engine and platform use the same license. Standalone clients and games can use the three public libraries under either permissive license.
These terms cover Atoll's own work. Third-party code and assets keep their own terms.

| Scope | SPDX license |
| --- | --- |
| Atoll by default, including all platform binaries and everything linking Pumpkin directly or transitively | [`GPL-3.0-only`](../../LICENSE) |
| `atoll-types`, `atoll-client` and `atoll-game-sdk`, including its WIT contract | `MIT OR Apache-2.0` (recipient's choice) |

Keep the three permissive libraries free of GPL dependencies throughout their dependency trees. Use shared data types, the public API and Atoll's WIT contract at the boundary. Keep the Wasmtime host and Pumpkin adapters on the platform side.

## Consequences

The proxy and test bots use the protocol adapter and fall on the GPL side even without a direct Pumpkin dependency. A new helper used by a permissive crate needs a dependency review. Each of the three libraries carries both license texts. Review third-party assets and notices separately before distribution.

## Alternatives considered

- **GPL for every crate** simplifies the license inventory but gives standalone API and game authors no permissive SDK choice.
- **Permissive terms for the entire workspace** would disregard the upstream license of the engine and protocol code we plan to distribute.

## Verification

Compare package manifests and resolved dependencies, including optional features and native, browser and guest builds, against the crate map. Run the [workspace and per-library checks](../development/ci.md#fast-checks). Before distributing binaries, verify the corresponding source, build instructions, patch log and notices against the same revision.

## Evidence

- [docs/ROADMAP.md](../ROADMAP.md), steps 5–7, 92, 98 and 100.
- [docs/architecture/crate-map.md](../architecture/crate-map.md).
- [docs/requirements/platform.md](../requirements/platform.md), PL-036–038 and PL-041.
- [Cargo.toml](../../Cargo.toml), workspace package defaults.
- [crates/atoll-types/Cargo.toml](../../crates/atoll-types/Cargo.toml), [crates/atoll-client/Cargo.toml](../../crates/atoll-client/Cargo.toml) and [crates/atoll-game-sdk/Cargo.toml](../../crates/atoll-game-sdk/Cargo.toml).
- [Pumpkin-MC/Pumpkin/LICENSE](../../vendor/pumpkin/LICENSE) and [Pumpkin-MC/Pumpkin/assets/NOTICE.md](../../vendor/pumpkin/assets/NOTICE.md).
- [Pumpkin-MC/Pumpkin/crates/pumpkin-core/Cargo.toml](../../vendor/pumpkin/crates/pumpkin-core/Cargo.toml) and [Pumpkin-MC/Pumpkin/crates/pumpkin-protocol/Cargo.toml](../../vendor/pumpkin/crates/pumpkin-protocol/Cargo.toml), workspace license inheritance.
