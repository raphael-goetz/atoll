# ADR-0001 · Rust-only Cargo workspace and crate boundaries

**Status** Accepted · **Date** 2026-12-20

## Context

A change to a shared type can affect a native server, a browser and a game written outside Atoll. We need to check those targets together while keeping client and guest dependencies separate from the engine. Pumpkin declares GPL-3.0-only in [Pumpkin-MC/Pumpkin/Cargo.toml](../../vendor/pumpkin/Cargo.toml).

## Decision

Use one Rust-only Cargo monorepo. The [fixed crate map](../architecture/crate-map.md) defines each member, build target, responsibility and dependency boundary. Use Rust for the CLI, build automation (`xtask`), services, games and browser code. Allow documentation, configuration, generated design CSS, WIT interfaces and static assets alongside Rust.

- Keep domain logic behind Rust APIs. Register operations in `atoll-ops` and keep transport adapters thin ([ADR-0005](0005-operation-registry.md)).
- Exclude `vendor/pumpkin` from the workspace. Limit direct Pumpkin dependencies to `atoll-wire` and `atoll-pumpkin` ([ADR-0002](0002-pumpkin-integration.md)).
- Keep `atoll-types`, `atoll-client` and `atoll-game-sdk` free of direct and transitive GPL dependencies. GPL platform crates may consume those libraries. Keep the boundary in force while the license proposal awaits owner confirmation ([ADR-0012](0012-licensing.md)).

## Consequences

A single change can update a schema, clients and tests together. Feature selection and native dependencies can still break browser or guest builds, so a host build alone is insufficient.

## Alternatives considered

- **Separate repositories per service** allow independent releases but require coordinated changes for shared contracts.
- **A separate browser language and toolchain** would widen UI library choices while duplicating bindings and preventing direct reuse of the Rust model sampler.

## Verification

Run `cargo check --workspace`, build the browser and guest targets separately, and inspect Cargo metadata for every supported feature set. Fail on extra Pumpkin importers, upstream workspace members or a GPL dependency reachable from a permissive crate.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 4–7, 9–10, 44, 91–92 and 100.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md), especially the license columns and Rules.
- [raphael-goetz/atoll/docs/requirements/platform.md](../requirements/platform.md), PL-008–010 and PL-035–037.
