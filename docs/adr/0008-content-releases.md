# ADR-0008 · Deterministic builds from immutable Kraken releases

**Status** Accepted · **Date** 2026-12-20

## Context

A saved custom block, its server behavior and the model seen by a player must keep referring to the same thing after an edit. A renderer may substitute a vanilla block state, and a client can accept a pack before it finishes loading. See [Pumpkin-MC/Pumpkin/crates/pumpkin-protocol/src/java/server/play/resource_pack_response.rs](../../vendor/pumpkin/crates/pumpkin-protocol/src/java/server/play/resource_pack_response.rs) for the separate response states.

## Decision

Compile one **immutable Kraken release** deterministically into the resource pack, registries and runtime definitions. Permanent, namespaced logical content IDs survive display name changes, saves, rebuilds and rollbacks. Keep revision digests and target-specific visual carriers separate from identity. Tombstone retired IDs and never reassign them.

1. Freeze reviewed revisions, references and asset digests. Pin the schema, compiler, target profile and allocation manifest. Reject missing dependencies and incompatible capabilities.
2. `atoll-content` validates definitions and preserves existing carrier assignments. Allocate new entries in stable ID order. `atoll-model` imports and bakes models. `atoll-pack` sorts paths, canonicalizes JSON without reordering meaningful arrays and fixes ZIP timestamps and compression settings.
3. Verify every output and store the complete set by digest. Publish its manifest only if the expected environment generation still matches ([ADR-0004](0004-storage.md)). Distribute committed changes to proxies and servers.
4. Consumers stage and acknowledge the complete set and switch at the declared safe boundary. For pack-dependent visuals, require successful application of every required pack for the session and release, matched by UUID. Acceptance or download alone is insufficient.

## Consequences

Build inputs and prior allocations must remain available. Failed builds leave the environment head unchanged. A consumer that rejects an update keeps the prior compatible set and reports the failure. Rollback promotes a retained compatible manifest as a new generation.

## Alternatives considered

- **Direct changes to live registry rows** take effect immediately but could expose mixed pack and gameplay revisions.
- **Identity derived from a name, carrier or payload hash** simplifies lookup but can break saved references after a rename, remapping or edit.

## Verification

Build twice with permuted input order and compare bytes and digests for every output. Rename an item and reload a saved stack. Race two promotions, interrupt a pack load and restore the old release. Check that each consumer uses one complete compatible set.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 31–38, 41–44, 50 and 61–67.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/content.md](../requirements/content.md), CT-001–021 and CT-038–041.
- [raphael-goetz/atoll/docs/requirements/cms.md](../requirements/cms.md), KR-001–006, KR-012–029.
- [raphael-goetz/atoll/docs/requirements/runtime.md](../requirements/runtime.md), RT-017–021.
- [Xiao-MoMi/craft-engine/core/src/main/java/net/momirealms/craftengine/core/pack/allocator/VisualBlockStateAllocator.java](https://github.com/Xiao-MoMi/craft-engine/blob/1a0958f5d3a7b1fa4e20b67e56d57bd732b94b86/core/src/main/java/net/momirealms/craftengine/core/pack/allocator/VisualBlockStateAllocator.java), a precedent for retaining visual assignments.
