# Find your way around the code

You'll follow a Studio button to the server and find the file and test for
a change of your own.

**You need** Git, a [copy of Atoll](first-change.md#start-a-branch) and a text
editor. Open the folder with [Cargo.toml](../../Cargo.toml). You can leave
Atoll stopped.

| I want to… | Start here |
| --- | --- |
| Change some text | [Edit the sign-in help](first-change.md) |
| Add a game template | [Copy Parkour and change one rule](add-a-template.md) |
| Give games a new ability | [Add a call to the game SDK](add-a-game-ability.md) |
| Add a page to Studio | [Make a Backup history tab](add-a-studio-page.md) |

## What starts when I run `atoll up`?

Open [`run` in up.rs](../../crates/atoll/src/up.rs). Each box below names
a **crate**, a Rust library or program under `crates/`. Follow the arrows
to see who calls whom when you ask for another server.

```text
[atoll-studio] --> [atoll-client] -- HTTP --> [atoll-api]
                                                   ^  |
[atoll-node] ------ asks for work -----------------+  v
     |                                          [atoll-ops]
     | starts                                         |
     v                                                v
[atoll-server] --> [atoll-game-host]           [atoll-control]
```

The [control plane](how-it-fits.md#start-in-the-lobby) records which servers
you want. The [node](../../crates/atoll/src/up/agent.rs) starts one process
per server, beginning with the lobby. Minecraft players connect through the
[proxy](../../crates/atoll-proxy/src/lib.rs). In an arena,
[`MatchGames`](../../crates/atoll-server/src/games.rs) runs a separate copy
of the compiled game, a WebAssembly **component**, for each match.

See the [crate map](../architecture/crate-map.md) for other libraries,
[`xtask/`](../../xtask/src/main.rs) for build tools and
[`packaging/`](../../packaging/) for distribution files.

## Follow a button press

In **Servers**, a group holds copies of one server. Each copy is an
**instance**. Imagine asking for two copies for one hour. Follow the
operation, a named action shared by Studio, the terminal, HTTP and MCP tools.

1. Find **Set a temporary count** in [the group menu](../../crates/atoll-studio/src/instances/detail.rs) for groups that keep spare copies ready (`ReadyBuffer`).
2. In [`ScaleDialog`](../../crates/atoll-studio/src/instances/groups.rs), `scale_input` sets `replicas` and `expires_at` for `group.scale`.
3. [Studio](../../crates/atoll-studio/src/instances.rs) asks for a plan through [`Client::invoke`](../../crates/atoll-client/src/lib.rs).
4. The [operation registry](../../crates/atoll-ops/src/control.rs) checks `network.scale` before [`ScaleGroup`](../../crates/atoll-control/src/commands.rs) previews the change.
5. When you [confirm](../../crates/atoll-studio/src/confirm.rs), [apply](../../crates/atoll-ops/src/mutation.rs) rechecks access and the plan, then [saves the assignments](../../crates/atoll-control/src/repository.rs).
6. [`Agent::tick`](../../crates/atoll-node/src/lib.rs) picks up the work, [starts the server](../../crates/atoll-node/src/monitor.rs) and sends `node.report`.

**It worked if you can explain why Studio can accept two copies while only
one is running.** Compare the requested count (`manual.replicas`) with
each copy's `phase` in [Studio](../../crates/atoll-studio/src/instances/overview.rs).

## Find the code and its tests

Run these from the repository root. `git grep` searches tracked files.
Use `-F` for exact text and `-w` for a whole word.

```sh
git grep -n -F '"group.scale"' -- crates/atoll-ops/src
git grep -n -F 'How many should run?' -- crates/atoll-studio/src
git grep -n -F 'Manual overrides require a future expiry' -- crates
git grep -n -F 'scale_input(' -- crates/atoll-studio/src
git grep -n -w ScaleGroup -- crates
```

1. In `control.rs`, follow `domain::ScaleGroup` to the import. Rust spells
   the folder name `atoll-control` as `atoll_control`.
2. Compare the field label in `groups.rs` with the error in `commands.rs`.
   For a changing name or number, search for the words beside it.
3. Follow `scale_input(` to [the Studio test](../../crates/atoll-studio/src/instances/tests.rs)
   `only_ready_buffers_need_an_expiring_scale_request`.
4. Look under `tests/` for uses of `ScaleGroup` outside its crate.
   [tests/all/main.rs](../../crates/atoll-ops/tests/all/main.rs) includes
   [the operation tests](../../crates/atoll-ops/tests/all/control.rs) with `mod control`.

**It worked if you found where Studio sets the time and where Atoll
rejects a request without it.** Look for
`ready_buffer_counts_allocations_and_only_accepts_temporary_overrides`.

## Where does my change go?

| I want to change… | Start in |
| --- | --- |
| The `/play` list or lobby greeting | [atoll-proxy](../../crates/atoll-proxy/src/session/games.rs) · `list`, `greet`, `hint` |
| Chat limits | [atoll-chat](../../crates/atoll-chat/src/limits.rs) · `Limiter::charge` |
| What happens when someone joins Parkour | [atoll-game-sdk](../../crates/atoll-game-sdk/examples/parkour.rs) · `player_joined` |
| Template defaults or bot routes | [atoll-ops](../../crates/atoll-ops/src/games/template.rs) · `numbers`, `scenario_for` |
| Files copied by `atoll game new` | [atoll](../../crates/atoll/src/games/project.rs) · `create` |
| An item's fields or resource pack | [atoll-content](../../crates/atoll-content/src/items/mod.rs) · `Item`, [atoll-pack](../../crates/atoll-pack/src/compiler/mod.rs) · `compile` |
| How many copies a queue needs | [atoll-control](../../crates/atoll-control/src/scaling/forecast.rs) · `Forecast::target` |
| Staff permissions | [atoll-auth](../../crates/atoll-auth/src/roles.rs) · `BUILTINS` |
| How Tern shows a plan | [atoll-studio](../../crates/atoll-studio/src/assistant.rs) · `plan_view` |
| A shared button | [atoll-ui](../../crates/atoll-ui/src/controls.rs) · `Button` |

Coming from [Java plugins](from-paper.md)? Use the [game SDK](../../crates/atoll-game-sdk/src/game.rs)
for match rules. `Game::new` starts a match, `Game::input` handles events
and `Ctx::after` schedules a timer. See [the game permissions](game-rules.md#what-the-game-can-ask-for).

## Before you edit

- Follow [the contribution rules](../../CONTRIBUTING.md#where-the-code-goes)
  for Pumpkin patches and [license checks](../development/ci.md#fast-checks).
- Edit [design tokens](../../design/tokens.json) and run `cargo xtask tokens`.
  For API changes, [review the snapshot](test-a-change.md#review-a-changed-snapshot)
  before setting `ATOLL_BLESS_OPENAPI=1`.
- Discuss [changes to stored data](../architecture/store-versions.md) first.
  Under `~/.atoll/control` or your `--data-dir`, [atoll-store](../../crates/atoll-store/src/blob.rs)
  keeps records in `atoll.redb` and large files in `blobs/`.

> **Careful.** Never edit the data folder by hand. It contains credentials
> and files that belong together. Read logs in **Servers**. [Back up](backups.md)
> and [restore](restore.md) the network as a unit.

## Next

[Make your first change](first-change.md) to the Studio sign-in page.
