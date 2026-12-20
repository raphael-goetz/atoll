# ADR-0007 · Studio in the browser with Dioxus and wgpu

**Status** Accepted · **Date** 2026-12-20

## Context

An operator needs a live overview on the same installation that a builder uses to inspect maps and animations. Both need shared controls and accurate previews. The map browser must work without joining the game. See [raphael-goetz/atoll/docs/requirements/maps.md](../requirements/maps.md), MP-034–046.

## Decision

Build `atoll-studio` as a **Dioxus 0.7** client-side Rust app compiled to WebAssembly. Serve its static assets from `atoll`. Use `atoll-client` for JSON requests and authorized WebSocket updates ([ADR-0005](0005-operation-registry.md)). Keep permission checks on the server.

- `atoll-ui` implements the [style guide](../style-guide/README.md) with shared components and CSS generated from [raphael-goetz/atoll/design/tokens.json](../../design/tokens.json). Show the active environment and mark stale telemetry.
- Share `atoll-content` validation and `atoll-model` animation sampling with the runtime. Treat server validation as authoritative.
- Generate textured map tiles at multiple detail levels in `atoll-mapgen` off the simulation thread. Stream visible tiles into `atoll-mapview`. Use **wgpu** for 3D views, preferring WebGPU with a WebGL2 fallback. Keep common rendering and picking within fallback limits.

## Consequences

Static hosting needs no second app service. Browser startup includes the WASM download. Tile decoding, GPU uploads and cache growth need bounds. A coarse tile can guide the camera, but final placement requires an exact pick.

## Alternatives considered

- **A separate JavaScript viewer**, as in [BlueMap-Minecraft/BlueMap/common/webapp/src/js/MapViewer.js](https://github.com/BlueMap-Minecraft/BlueMap/blob/53bf3d900d308b3226d45c3591625dbd538c881a/common/webapp/src/js/MapViewer.js), provides a useful tiled viewer precedent but adds a second implementation language.
- **WebGPU only** simplifies rendering tests while excluding browsers that can use only WebGL2.

## Verification

Load Studio from `atoll` alone. Replay a model sample against the server result. Inspect the same map revision, move the camera and pick a known block with each graphics backend. Interrupt the event stream and check the last-update indication.

## Evidence

- [raphael-goetz/atoll/docs/ROADMAP.md](../ROADMAP.md), steps 2, 13, 19, 44, 71–74 and 78–80.
- [raphael-goetz/atoll/docs/architecture/crate-map.md](../architecture/crate-map.md).
- [raphael-goetz/atoll/docs/requirements/platform.md](../requirements/platform.md), PL-028–034.
- [raphael-goetz/atoll/Cargo.toml](../../Cargo.toml), Dioxus web and wgpu features.
- [raphael-goetz/atoll/docs/style-guide/README.md](../style-guide/README.md), principles and token use.
- [gfx-rs/wgpu/README.md](https://github.com/gfx-rs/wgpu/blob/trunk/README.md), WebGPU and WebGL2 on WASM.
