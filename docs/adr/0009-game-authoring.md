# ADR-0009 · Rust games as per-match WebAssembly components

**Status** Accepted · **Date** 2026-12-20

## Context

A single arena process should run several rounds independently. A guest that exceeds its budget or retains a handle from a finished round must not control another match. Game authors also need an API that survives Pumpkin updates. See [raphael-goetz/atoll/docs/requirements/runtime.md](../requirements/runtime.md), RT-033 and RT-038.

## Decision

Write games in Rust against the permissive `atoll-game-sdk`. Compile them to WebAssembly (WASM) components (`wasm32-wasip2`) with a versioned WIT interface. `atoll-game-host` embeds Wasmtime inside `atoll-server`. Keep engine types, storage and networking on the host side.

- Kraken holds the editable game definition. Its release pins the component digest, rules, maps, kits and content dependencies ([ADR-0008](0008-content-releases.md)).
- **The match is the unit of execution.** Give each match its own guest instance, roster, lifecycle, timers, world view and resource budget. Restrict host calls to granted capabilities and validate the match ownership of handles.
- Meter guest execution, memory and host work. On exit or trap, stop the guest, release its handles and overlay, and report the outcome. Activate replacement game code for new matches by default. Existing matches finish on their pinned release.

## Consequences

Games can be distributed independently of a native server build. The host must maintain WIT compatibility, pay for calls across the component boundary and clean up even when a guest fails. Batch frequent events and measure their cost.

## Alternatives considered

- **Native dynamic plugins** allow direct calls but share the process's privileges and require compatible platform builds. See [Pumpkin-MC/Pumpkin/crates/pumpkin-core/src/plugin/loader/native.rs](../../vendor/pumpkin/crates/pumpkin-core/src/plugin/loader/native.rs).
- **Direct use of Pumpkin's plugin WIT** reuses bindings but couples games to a server-wide API. Compare [Pumpkin-MC/Pumpkin/crates/pumpkin-plugin-wit/v0.2/plugin.wit](../../vendor/pumpkin/crates/pumpkin-plugin-wit/v0.2/plugin.wit).

## Verification

Run two matches in one arena. Deny a cross-match handle, exhaust one guest's budget and verify the other keeps ticking. Promote a replacement component and check that only a new match sees it. Build an example game without a GPL dependency.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 25, 29, 66 and 91–94.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/gameplay.md](../requirements/gameplay.md), GM-001–010 and GM-014.
- [raphael-goetz/atoll/Cargo.toml](../../Cargo.toml), Wasmtime component support.
- [bytecodealliance/wasmtime/README.md](https://github.com/bytecodealliance/wasmtime/blob/main/README.md), Rust component target.
- [Pumpkin-MC/Pumpkin/crates/pumpkin-wasm-host/src/worldgen_worker.rs](../../vendor/pumpkin/crates/pumpkin-wasm-host/src/worldgen_worker.rs), precedent for bounding guest and host work.
