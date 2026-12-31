# Quests

Write a quest in Studio and players find it the same evening. They open the
list with `/quests`, accept a quest with a click, play, and collect the reward
with another click. The guide `docs/guide/quests.md` leads from the
installation to the first collected reward.

## What a quest can ask for

- **Play rounds** or **win rounds**, of any game, of one game or on one map.
- **Talk to somebody** or **find a place**: a click on a character or on a
  floating text, in the lobby or in a game.

A quest has up to ten steps, one after the other. It can be there once, every
day or every week, and it can open after another quest. The reward is one of
the rewards of your network. A player can have ten quests under way at a time,
and the list shows up to 256.

## What stays when you change a quest

Players finish the version that they accepted. A quest that you take out of
the list can still be finished and collected. A reward is paid once, for a
quest of every day once a day, also when you let a player start over.

## How it is built

Atoll has no code for quests. This folder uses only what every part can use.

| File | What it is |
| --- | --- |
| [part.toml](part.toml) | Everything the part brings and the rights that it asks for |
| [types/quest.json](types/quest.json) | What you write in Studio, with the words of the form |
| [recipes](recipes) | When something happens and which step answers |
| [rust/src/lib.rs](rust/src/lib.rs) | The rules, as a service without access to anything |
| [lists/quests.json](lists/quests.json) | How a row looks to players |
| [texts](texts) | Every sentence for players, in English and German |
| [studio](studio) | The two pages in Studio |

Another part can ask whether a player has finished a quest, with the fact
`reef.quest_finished` and the right `reef.quests.read`.

## Change the service

The service needs only the public Rust SDK. From the root of the repository,
run its tests and build it:

```sh
SDK='patch.crates-io.atoll-game-sdk.path="crates/atoll-game-sdk"'
MAP="target.wasm32-wasip2.rustflags=[\"--remap-path-prefix=$HOME=/build\"]"
cargo test --locked --manifest-path parts/quests/rust/Cargo.toml --config "$SDK"
cargo build --locked --release --manifest-path parts/quests/rust/Cargo.toml \
  --target wasm32-wasip2 --config "$SDK" --config "$MAP"
```

Then put the component and its lock in place. A test fails as long as the
source and the component do not belong together. Name the `quests.wasm` that
the build wrote below your target directory:

```sh
ATOLL_QUESTS_COMPONENT=path/to/quests.wasm cargo test --locked -p atoll-part --test quests
```

The sources and the component are available under the MIT license or the
Apache License 2.0, at your choice.
