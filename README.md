# Atoll

**Private · Pre-alpha · Workspace skeleton**

Atoll is a Rust game maker for Minecraft Java Edition servers and networks.
The goal is for a small team to run a lobby and a game on one affordable machine, with embedded storage and no required paid services.
Teams will be able to add nodes when they outgrow that machine.

Try `cargo run -p atoll -- system info` to call the first [registered operation](docs/architecture/operations.md).
Use `atoll ops list` to inspect its schemas or `atoll mcp` to serve tools over stdio.
Running a network with `atoll up` is the milestone for [step 20](docs/ROADMAP.md).

To run a Java lobby now, follow the [proxy and server quickstart](crates/atoll-proxy/README.md).
The [shared TOML example](crates/atoll-proxy/atoll.example.toml) keeps both
listeners on loopback and requires signed Velocity forwarding. Online logins
contact Mojang's session service over HTTPS. Offline mode is for local tests.

## Start here

- [Roadmap](docs/ROADMAP.md) lists the steps, dependencies and acceptance checks.
- [Vision](docs/vision.md) explains who Atoll serves and how we will measure cost.
- [Architecture](docs/architecture/) and the [crate map](docs/architecture/crate-map.md) identify where each feature belongs.
- [Architecture decisions](docs/adr/README.md) record the reasons behind the design.
- [Studio style guide](docs/style-guide/README.md) covers the interface and design tokens.
- [Run Studio](docs/api/README.md#open-studio) builds the browser app and serves it with the API.
- [Requirements](docs/requirements/) describe the behavior to verify in each domain.

## Planned pillars

The nine pillars in [docs/vision.md](docs/vision.md#one-game-maker-nine-parts)
have acceptance checks in [docs/ROADMAP.md](docs/ROADMAP.md).

| Area | What teams will be able to do |
| --- | --- |
| Server runtime | Run games on Pumpkin with Atoll hooks for worlds, ticks and events. |
| Content | Build and host packs for custom items, blocks, animated Blockbench mobs, sounds, fonts, menus and cinematics. |
| Server distros | Choose a lean lobby, arena, build, survival or development profile, with proxy limbo for waiting players. |
| Network management | Route players through proxies, manage queues and scale replicas across nodes. |
| Kraken CMS | Review, publish and roll back versioned content and configuration across a live network. |
| Building and maps | Edit worlds, explore them in 3D from a browser and release reviewed snapshots. |
| Moderation and support | Investigate reports, manage sanctions and appeals, and help players in live conversations. |
| AI and automation | Use the same permission-checked operations through the API, CLI and Model Context Protocol (MCP) server. |
| Studio | Manage the network, edit content and preview changes in one Dioxus web app. |

## Build and test

Use rustup and run commands from the repository root. [The toolchain file](rust-toolchain.toml)
selects stable Rust, rustfmt, Clippy and both WebAssembly targets. The
[workspace](Cargo.toml) requires Rust 1.97 or newer. Keep an existing
`CARGO_TARGET_DIR` so Cargo can reuse build artifacts.

Start with one crate to save disk space. These commands build the CLI,
print its version, run its tests and try the [xtask alias](.cargo/config.toml).

```sh
cargo build -p atoll
cargo run -p atoll -- --version
cargo test -p atoll
cargo xtask --version
```

For changes that span the workspace, run the full checks.

```sh
cargo fmt --all --check
cargo check --workspace
cargo clippy --workspace -- -D warnings
cargo test --workspace
cargo check --target wasm32-unknown-unknown \
  -p atoll-types -p atoll-client -p atoll-content -p atoll-model \
  -p atoll-mapview -p atoll-ui -p atoll-studio
cargo check --target wasm32-wasip2 -p atoll-game-sdk
```
