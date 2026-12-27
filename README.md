# Atoll

**Private · Pre-alpha**

Atoll is a free game maker and server platform for Minecraft Java Edition.
One Rust program runs your lobby, proxy, game servers and Studio, the web app
where you make games, test them with bots and answer players.

<p align="center">
  <img src="design/network.svg" width="640" alt="Players travel from a lantern-lit lobby to an arena, a survival island and a haunted manor.">
</p>

Start on one Linux or macOS machine with embedded storage and no required
paid services. You will be able to add nodes when you outgrow it, but not yet.
Atoll has been tested with bots, but no community has run on it yet.

## Run a network in one command

With the [self-contained executable](docs/guide/installation.md), run

```sh
atoll up
```

Follow the [quickstart](docs/guide/quickstart.md) to sign in and join your
lobby, [make a game](docs/guide/make-a-game.md) from a template or see
[what we measured](docs/architecture/benchmarks.md#the-network).

From source, run `cargo xtask studio` once, then `cargo run -p atoll -- up`
from the repository root. The development build reads `target/studio`.

1. Wait for the lobby to become ready. For the first Studio sign-in, press
   Ctrl-C, run `atoll auth bootstrap`, enter a password at the hidden prompt
   and restart `atoll up`. Bootstrap runs once with control stopped. Use the same
   `--data-dir DIR` on all commands if you change the default `~/.atoll/control`.
2. Open the printed Studio URL, sign in as `owner` and connect a **Java
   26.4.1** client to `localhost:25565`. Watch the lobby and its player count
   on **Overview**. Run `atoll status` in another terminal for live endpoints.
3. Press Ctrl-C to drain and stop. Restarting reuses the network, template,
   node and forwarding keys, and the saved lobby target. The default lobby
   uses a fresh flat world each time. The proxy keeps players in limbo while
   the lobby is unavailable.

Management stays on loopback (port 8080). Use the printed origin with a
[hosted MCP profile](docs/architecture/ai.md) and a network-scoped
`network.read` grant for `instance_list`. HTTP MCP is at `/v1/mcp`.
Only the Java listener can be exposed with `--listen-public ADDR`. By
default the only external service contacted is Mojang's HTTPS session
service during online login. For isolated tests, `atoll up --offline-dev`
skips account verification and requires loopback. Keep the data directory
private. No external database, container daemon or model provider is needed.

See the [end-to-end test and idle memory measurement](docs/development/ci.md#one-command-network).

Try `cargo run -p atoll -- system info` to call the first [registered operation](docs/architecture/operations.md).
Use `atoll ops list` to inspect its schemas or `atoll mcp` to serve tools over stdio.

## Install a release

Release archives for Linux (x86_64 and aarch64) and macOS (Apple silicon and
Intel) contain the self-contained `atoll` executable, optional systemd units,
license texts and a manifest. Follow the [quickstart](docs/guide/quickstart.md)
from download to a running lobby, or the [installation guide](docs/guide/installation.md)
for services and containers. From source, `cargo xtask dist` builds the
archive for the host in `target/dist`.

## Start here

- [The Atoll book](docs/README.md) collects the guides and the documents below. Build it with `cargo xtask docs`.
- [Roadmap](docs/ROADMAP.md) lists the steps, dependencies and acceptance checks.
- [Status](docs/STATUS.md) records what is done, what is under construction and what comes next.
- [Vision](docs/vision.md) explains who Atoll serves and how we will measure cost.
- [Pitch deck](pitch/README.md) presents Atoll to people who run a network, as slides and as a PDF.
- [Architecture](docs/architecture/) and the [crate map](docs/architecture/crate-map.md) identify where each feature belongs.
- [Architecture decisions](docs/adr/README.md) record the reasons behind the design.
- [Studio style guide](docs/style-guide/README.md) covers the interface and design tokens.
- [Run Studio](docs/api/README.md#open-studio) builds the browser app and serves it with the API.
- [Standalone proxy and server](crates/atoll-proxy/README.md) explains signed Velocity forwarding and the [shared TOML example](crates/atoll-proxy/atoll.example.toml).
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
