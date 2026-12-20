# ADR-0002 · Pinned Pumpkin subtree and engine hooks

**Status** Accepted · **Date** 2026-12-20

## Context

Two engine decisions happen too early for a high-level plugin alone. Opening a level can start region conversion, and the item behavior table uses a base item number. A published map must survive startup unchanged, and two custom items can share a base item. See [Pumpkin-MC/Pumpkin/crates/pumpkin-world/src/level.rs](../../vendor/pumpkin/crates/pumpkin-world/src/level.rs) and [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/item/registry.rs](../../vendor/pumpkin/crates/pumpkin-core/src/item/registry.rs).

## Decision

Vendor upstream Pumpkin as a **squashed git subtree** at `vendor/pumpkin`. Pin [Pumpkin-MC/Pumpkin at d93303e](https://github.com/Pumpkin-MC/Pumpkin/commit/d93303e89fb90750181d11867d7492383399a1c2) (2026-12-20). Exclude its workspace from ours and use Cargo path dependencies. Only `atoll-wire` and `atoll-pumpkin` may depend directly on Pumpkin crates. The first adapts the Java protocol and the second adapts the engine. Keep upstream types inside these two crates. Atoll does not use the [crate map’s plugin SDK exception](../architecture/crate-map.md#rules).

Use existing interfaces where they suffice. Offer generic hooks upstream first. Maintain remaining engine changes as a reviewed patch series, one concern per commit. Log each patch in [raphael-goetz/atoll/vendor/PATCHES.md](../../vendor/PATCHES.md) with its purpose, files and upstream status. Keep product policy, game code and Kraken schemas in Atoll.

### Planned hooks

The last column identifies the upstream code to review at the pin. These are planned integration points, with links relative to `Pumpkin-MC/Pumpkin/crates/`.

| Hook | Required behavior | Upstream source |
| --- | --- | --- |
| Host lifecycle | Separate construction, tick start, readiness, drain and stop. Accept per-instance paths and return shutdown results. | [pumpkin-core/src/lib.rs](../../vendor/pumpkin/crates/pumpkin-core/src/lib.rs) |
| Tick capabilities | Enable only declared subsystems. Drain a bounded, ordered host command queue before simulation. | [pumpkin-core/src/server/ticker.rs](../../vendor/pumpkin/crates/pumpkin-core/src/server/ticker.rs) |
| Storage policy | Choose read-only, copy-on-write or writable storage before opening files. Prevent implicit conversion of published maps and report save failures. | [pumpkin-world/src/level.rs](../../vendor/pumpkin/crates/pumpkin-world/src/level.rs) |
| Item resolution | Resolve behavior from the complete stack and interaction context. Validate incoming components before inventory writes. | [pumpkin-core/src/item/registry.rs](../../vendor/pumpkin/crates/pumpkin-core/src/item/registry.rs) |
| Block commits | Commit checked block changes and custom state together, including bulk writes. A failed change updates neither. | [pumpkin-core/src/world/mod.rs](../../vendor/pumpkin/crates/pumpkin-core/src/world/mod.rs) |
| Entity visuals | Persist display item stacks, keep temporary rig children out of saves and report viewer tracking changes. | [pumpkin-core/src/entity/decoration/display.rs](../../vendor/pumpkin/crates/pumpkin-core/src/entity/decoration/display.rs) |
| Pack lifecycle | Correlate responses by connection and pack UUID in configuration and play. Resolve each push once, including decline, failure and timeout. | [pumpkin-core/src/net/java/pending.rs](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/pending.rs) and [play handler](../../vendor/pumpkin/crates/pumpkin-core/src/net/java/play/resource_pack_response.rs) |
| Policy ordering | Order handlers deterministically and enforce final admission, chat, command and inventory policy after mutable handlers. | [pumpkin-core/src/plugin/mod.rs](../../vendor/pumpkin/crates/pumpkin-core/src/plugin/mod.rs) |
| Effective configuration | Validate changes and acknowledge the applied revision, tick and settings. Flag changes requiring restart. | [pumpkin-core/src/net/management/handlers.rs](../../vendor/pumpkin/crates/pumpkin-core/src/net/management/handlers.rs) |
| Observability | Time the whole tick including callbacks and report phase durations, queue pressure and chunk activity. | [pumpkin-core/src/server/ticker.rs](../../vendor/pumpkin/crates/pumpkin-core/src/server/ticker.rs) and [chunk sender](../../vendor/pumpkin/crates/pumpkin-core/src/net/chunk_sender.rs) |

## Consequences

One checkout contains the exact engine source. Imports add bulk to the repository, and each upstream update requires a review of the patch series and generated data.

## Alternatives considered

- **Cargo Git dependency with plugins only** avoids local engine patches but leaves startup storage policy and tick scheduling outside Atoll's control.
- **Fork plus submodule** isolates upstream history and patch review at the cost of a separate checkout and synchronization workflow. Revisit this option when Atoll becomes public.
- **Unsquashed subtree** retains upstream history in the monorepo. The pinned upstream commit and patch log give us the provenance we need without importing that history.

## Verification

On a candidate pin, replay the series, retire merged patches and compare the resulting diff with the log. Check direct dependency edges, then run each distro's lifecycle, storage, protocol, content and performance tests before moving the pin ([ADR-0003](0003-minecraft-versions.md)).

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 7–8, 21–23, 30, 34–38 and 43–50.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/Cargo.toml](../../Cargo.toml), workspace exclusions and path dependencies.
- [raphael-goetz/atoll/docs/requirements/runtime.md](../requirements/runtime.md), RT-001–005, RT-007–028 and RT-040.
