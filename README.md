# Atoll

**Private · Pre-alpha**

Atoll is a free game maker and server platform for Minecraft Java Edition.
One Rust program runs your lobby, proxy, game servers and Studio, the web app
where you make games, test them with bots and answer players.

<p align="center">
  <picture><source media="(prefers-reduced-motion: reduce)" srcset="design/banner.png"><img src="design/banner.gif" width="960" height="400" alt="Atoll at sunset. A tern perches on the A while an angler fishes from the last letter beside a glowing portal and lighthouse."></picture>
</p>

Start on one Linux or macOS machine with embedded storage and no required
paid services. You will be able to add nodes when you outgrow it, but not yet.
Atoll has been tested with bots, but no community has run on it yet.

## Run a network in one command

With a [release
archive](docs/guide/installation.md#build-an-archive-from-source), run this in
its folder:

```sh
./atoll up
```

From source, run `cargo xtask studio` and `cargo xtask games` once, then
`cargo run -p atoll -- up` from the repository root. The development build reads
`target/studio`.

1. Choose a password for Studio when the first start asks for it. It worked if
   you read `Atoll is ready.`
2. Join `127.0.0.1:25565` with Minecraft Java Edition 26.4.1. It worked if you
   stand on a stone platform.
3. Open `http://127.0.0.1:8080/` and sign in as `owner`. **Home** shows your
   lobby and who is in it.

Press Ctrl-C to stop. The next start uses the same network. [Try Atoll on your
computer](docs/guide/quickstart.md) goes on from here, until your friends are
in, your first game is open and your backup runs.

Studio, the API and MCP answer only on this computer. `atoll up --friends` [lets
your friends in](docs/guide/friends.md) and opens two ports, one for the game
and one for resource packs. By default Atoll contacts only Mojang, to check the
accounts of players. It needs no database, container or AI model. Keep its
folder `~/.atoll/control` private.

[Use Atoll in a terminal](docs/guide/terminal.md) has other folders and ports,
scripts and tests without Minecraft accounts. [Connect an
agent](docs/architecture/ai.md) shows how AI clients use the same operations.

[What we measured](docs/architecture/benchmarks.md#the-network) says how
many players one machine held. See also the [end-to-end test and idle memory
measurement](docs/development/ci.md#one-command-network).

Try `cargo run -p atoll -- system info` to call the first [registered operation](docs/architecture/operations.md).
Use `atoll ops list` to inspect its schemas or `atoll mcp` to serve tools over stdio.

## Install a release

Release archives for Linux (x86_64 and aarch64) and macOS (Apple silicon and
Intel) contain the self-contained `atoll` executable, optional systemd units,
license texts and a manifest. Follow [Try Atoll on
your computer](docs/guide/quickstart.md) from the archive to a running lobby, or the [installation guide](docs/guide/installation.md)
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
