# Atoll

Atoll is a free, open-source platform for making games and running a Minecraft network.
One Rust program starts a lobby, a proxy, game servers and Studio, the web app
where you manage them. You can start with a parkour course, let bots try it,
then open it to friends without writing code. [Visit the website](https://raphael-goetz.github.io/atoll/)
or [read the guide](https://raphael-goetz.github.io/atoll/docs/) there.

<p align="center">
  <picture><source media="(prefers-reduced-motion: reduce)" srcset="design/banner.png"><img src="design/banner.gif" width="1280" alt="Atoll. Make Minecraft networks affordable again."></picture>
</p>

**Pre-alpha · Java Edition 26.4.1 · Bedrock 26.70 and 26.71.**
The [load tests](docs/architecture/benchmarks.md#results) used bots on a
desktop computer. Try a fresh world and keep backups of anything you care about.

## Run from source

You need Linux or macOS, Git, [Rust via rustup](https://rustup.rs/) and a
Minecraft account to join. Install a C compiler and linker first.

- On macOS, run `xcode-select --install`.
- On Debian or Ubuntu, install `build-essential`.
- On Fedora, install `gcc`, `binutils` and `glibc-devel`.

Storage is built in. You don't need a separate database, containers or a
paid service. There is no binary release yet.

`cargo xtask studio` installs `wasm-bindgen` from `wasm-bindgen-cli` in
`~/.cargo/bin` if the version in `Cargo.lock` is missing there. This can
replace another version. Run these commands in a terminal.

```sh
git clone https://github.com/raphael-goetz/atoll
cd atoll
cargo xtask studio
cargo xtask games
cargo run --locked -p atoll -- up
```

The first build downloads dependencies, tools and
[server data from Mojang](crates/atoll-server/README.md#build-inputs-and-offline-test).
Studio and the game templates build into `target/`. On later starts, run
just the last command from the same folder.

1. Choose a password of at least 12 characters. Leave the terminal open
   when you see `Atoll is ready.`
2. In Minecraft, choose **Multiplayer → Direct Connection** and enter
   `127.0.0.1:25565`. You should land on a stone platform.
3. Open [Studio](http://127.0.0.1:8080/) and sign in as `owner`.
   **Home** should show one player in the lobby. That's you.

Press Ctrl-C to stop. Atoll keeps the network in `~/.atoll/control`.
Only this computer can connect by default. Before opening the game to
[friends](docs/guide/friends.md), choose [who can join](docs/guide/who-can-join.md).

[Take the code tour](docs/guide/code-tour.md) to find where to change a message or add a game template.

## What works today

- [Make a game](docs/guide/make-a-game.md) from a template, change its rules
  and open it to players. Type `/play` in the lobby to join.
- [Explore a map in 3D](docs/guide/maps.md), [build in game](docs/guide/building.md)
  and [publish an item](docs/guide/publish-content.md) with its resource pack.
- [Invite helpers](docs/guide/invite-helpers.md), [handle reports](docs/guide/moderation.md)
  and [set up encrypted backups](docs/guide/backups.md).
- [Let Bedrock players join](docs/guide/let-bedrock-players-join.md) from phones,
  tablets and Windows, next to Java players. So far only test bots have proved
  this. A real phone has not joined yet.

Plan on **one machine**. A second node can register but cannot run a server yet.
Survival has no travel to the Nether or the End.
Atoll does not run Java plugins and has no plans to support them.
Check the [known issues](docs/STATUS.md#known-issues-and-follow-ups)
before trusting Atoll with a world or player data.

## Pumpkin and Paper

Atoll builds on [Pumpkin](https://github.com/Pumpkin-MC/Pumpkin), a Minecraft
server written in Rust. We keep a pinned copy with [documented changes](vendor/PATCHES.md)
for things like running several matches and resetting a map. Atoll runs
independently of Paper. If your server relies on Paper or Bukkit plugins,
you can't bring those JARs across. For custom game logic, the
[Rust SDK](crates/atoll-game-sdk/) builds WebAssembly components.

## Find your way around

| Start here | What's inside |
| --- | --- |
| [Guide](docs/README.md) | [Quickstart](docs/guide/quickstart.md), [installation](docs/guide/installation.md) and everyday jobs |
| [Crates](crates/) | [The executable](crates/atoll/), [Studio](crates/atoll-studio/) and the [crate map](docs/architecture/crate-map.md) |
| [Architecture](docs/architecture/overview.md) | How the parts fit together and [why](docs/adr/README.md) |
| [Project website](https://raphael-goetz.github.io/atoll/) | The landing page and the guide. [Build a preview](docs/development/site.md) with `cargo xtask site` or [render a scene](crates/atoll-voyage/README.md) |
| [xtask](xtask/) and [packaging](packaging/) | Build tools, archive contents and service files |
| [Status](docs/STATUS.md) and [roadmap](docs/ROADMAP.md) | What's been tried, what broke and what's planned |

[Contributing](CONTRIBUTING.md) covers builds, tests and review. See also
[governance](GOVERNANCE.md) and the [code of conduct](CODE_OF_CONDUCT.md).
[Report security issues privately](SECURITY.md).

## License

Atoll, including the platform binaries, is [GPL-3.0-only](LICENSE) except for
[`atoll-types`](crates/atoll-types/), [`atoll-client`](crates/atoll-client/) and
[`atoll-game-sdk`](crates/atoll-game-sdk/). You can use those three libraries
under [MIT](crates/atoll-types/LICENSE-MIT) or
[Apache-2.0](crates/atoll-types/LICENSE-APACHE), at your choice.
Contributions follow the same terms as the part you change. There is no
separate contributor agreement.

The Pumpkin authors license the [vendored engine](vendor/pumpkin/) under
[GPL-3.0-only](vendor/pumpkin/LICENSE). Third-party materials keep their own terms,
including [game data](vendor/pumpkin/assets/NOTICE.md) and [fonts](design/fonts/README.md).

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.
