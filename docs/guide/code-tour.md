# Find your way around the code

You'll follow a Studio button all the way to a Minecraft server and find
the first file and test for a change of your own.

**You need** Git, a [copy of the source](first-change.md) and a text editor.
Open a terminal in the folder with [Cargo.toml](../../Cargo.toml).
You can take this tour without compiling anything or starting a network.

## What did I clone?

| Folder | What's in it |
| --- | --- |
| `crates/` | The Rust libraries and programs. A crate is a library or program that Rust compiles as a unit. |
| `xtask/` | Rust tools for jobs like building this book and compiling game templates. |
| `vendor/pumpkin/` | The copy of Pumpkin, the Minecraft server engine, that Atoll builds against. |
| `docs/` | This guide, the design decisions and the requirements. |
| `packaging/` | Files for distributing Atoll, including service and container settings. |

Start at [`run` in up.rs](../../crates/atoll/src/up.rs). The `atoll up`
command starts the **control plane**, which keeps track of the servers you
want, the **proxy**, which accepts Minecraft connections, and the web server.
The web server sends [Studio](../../crates/atoll-studio/src/main.rs) to
your browser. The browser runs it.

[`Node::start`](../../crates/atoll/src/up/agent.rs) starts another copy
of `atoll` as the **node**, the program that starts and watches servers on
this machine. It starts one [`atoll-server`](../../crates/atoll-server/src/main.rs)
process for each server it's asked to run. The first is the lobby.

One arena server can run several matches.
[`MatchGames`](../../crates/atoll-server/src/games.rs) uses
[atoll-game-host](../../crates/atoll-game-host/src/lib.rs) to run a separate
copy of the game for each match. Each game is a small compiled WebAssembly
program called a **component**. For the full picture, see the
[architecture](../architecture/overview.md) and [crate map](../architecture/crate-map.md).

## What happens when I press a button?

Follow **Servers** → a group → **⋯** → **Set a temporary count**.
A group is a set of copies of the same server. Each copy is an **instance**.
Picture one copy running and room for another. You want two copies for one hour.

1. Find `menu` in [detail.rs](../../crates/atoll-studio/src/instances/detail.rs).
   Look for `Action::Count`. The menu offers it on the group page when you
   have access to `group.scale`, no update is pending and the group uses
   `ReadyBuffer`. That's the rule that keeps spare copies ready as demand
   changes. A group with a fixed count won't show this menu item.
2. In [groups.rs](../../crates/atoll-studio/src/instances/groups.rs), find
   **What will happen** in `ScaleDialog`. Follow `on_press` to `submit`.
   With **How many should run?** set to 2 and **1 hour** selected,
   `scale_input` sets `replicas` to 2 and `expires_at` to one hour from now.
   The proposal gives you the name to search for.

   ```rust
   on_review.call(Proposal {
       title: format!("Set {} to {count}", group.name),
       operation: "group.scale",
       input,
       scope: scope.clone(),
       destructive: false,
   });
   ```

3. An **operation** is a named action with inputs, a result and a permission.
   In [instances.rs](../../crates/atoll-studio/src/instances.rs), `BoundChange`
   calls `checked_plan` to ask what the operation would do. `ReviewPanel`
   shows the plan in [`Confirm`](../../crates/atoll-studio/src/confirm.rs).
   When you confirm, Studio sends the same input with the plan ID and
   digest, a fingerprint of what you reviewed.
4. Follow `plan` and `apply` to [`Client::invoke`](../../crates/atoll-client/src/lib.rs).
   Both send `POST /v1/operations/group.scale`. The request mode tells them
   apart. In [atoll-api](../../crates/atoll-api/src/lib.rs), `router` maps
   `/v1/operations/{name}` to `call`, which passes the name to `invoke`.
5. In [control.rs in atoll-ops](../../crates/atoll-ops/src/control.rs), find
   `"group.scale"` in the registry, the list of operations. Its row pairs
   `ScaleGroup` with the permission `network.scale`.
   [`Registry::dispatch_with_input`](../../crates/atoll-ops/src/lib.rs)
   checks that permission before calling the handler.
6. In `control.rs`, follow the `preview` method on `Write` to
   [`ScaleGroup` in commands.rs](../../crates/atoll-control/src/commands.rs).
   It checks which group you can change and sets `group.manual` on a
   working copy. `plan_group` works out which servers to start or stop.
   At this point Atoll can save a plan without changing the group.
7. On confirmation, [`WriteServices::apply`](../../crates/atoll-ops/src/mutation.rs)
   checks permission again and compares a fresh preview with the plan.
   The handler calls [`Prepared::commit`](../../crates/atoll-control/src/repository.rs).
   Look for `tx.put(DESIRED`. The new count and assignments go into
   `control.desired` in the same transaction as the audit entry and receipt.
8. In [`Agent::tick`](../../crates/atoll-node/src/lib.rs) the node asks for
   work with `node.assignments`. [`Poll`](../../crates/atoll-control/src/queries.rs)
   reads its assignments. Follow `run_instance` in the node to
   [`Processes::start`](../../crates/atoll-node/src/local.rs), then
   [`supervise`](../../crates/atoll-node/src/monitor.rs) to see the monitor
   launch the server. The node's `report` method sends progress back with
   `node.report`.
9. Back in `instances.rs`, `outcome` says “Atoll accepted the new count.”
   That reply can arrive before the server starts. In `detail.rs`, `Server`
   refreshes the page after a successful change. Its `load` function
   reads the group with `group.get` and the copies with `instance.list`.
   [`Copies`](../../crates/atoll-studio/src/instances/overview.rs) shows
   the individual servers.

**It worked if you can explain why Studio can accept two copies while only
one is running.** The group's `manual.replicas` records the request.
The second instance's `phase` tells you how far it got.

## I want to change … Where do I start?

For a change to one game, try its [Rules tab](make-a-game.md#change-the-rules-later)
before changing the template for everyone.

| I want to change … | Crate | Start here |
| --- | --- | --- |
| The text of the `/play` chat command | `atoll-proxy` | [session/games.rs](../../crates/atoll-proxy/src/session/games.rs), `list` |
| The join message that names open games in the lobby | `atoll-proxy` | [session/games.rs](../../crates/atoll-proxy/src/session/games.rs), `greet` and `hint` |
| What players see when the lobby is full | `atoll-proxy` | [session/lobby.rs](../../crates/atoll-proxy/src/session/lobby.rs), `refused` |
| How often players can send chat messages | `atoll-chat` | [limits.rs](../../crates/atoll-chat/src/limits.rs), `Limiter::charge` |
| What happens when a player joins Parkour | `atoll-game-sdk` | [examples/parkour.rs](../../crates/atoll-game-sdk/examples/parkour.rs), `player_joined` |
| The default number of runs in the Parkour template | `atoll-ops` | [games/template.rs](../../crates/atoll-ops/src/games/template.rs), `Template::numbers`, row `"runs"` |
| What the template's test bots try | `atoll-ops` | [games/template.rs](../../crates/atoll-ops/src/games/template.rs), `scenario_for` |
| The files a new game project gets | `atoll` | [games/project.rs](../../crates/atoll/src/games/project.rs), `create` |
| How a custom mob walks around blocks | `atoll-pumpkin` | [mobs/body.rs](../../crates/atoll-pumpkin/src/mobs/body.rs), `Body::step` |
| Which fields a custom item can have | `atoll-content` | [items/mod.rs](../../crates/atoll-content/src/items/mod.rs), `Item` |
| How Atoll builds a resource pack | `atoll-pack` | [compiler/mod.rs](../../crates/atoll-pack/src/compiler/mod.rs), `compile` |
| How many server copies a queue needs | `atoll-control` | [scaling/forecast.rs](../../crates/atoll-control/src/scaling/forecast.rs), `Forecast::target` |
| How the node starts a server process | `atoll-node` | [monitor.rs](../../crates/atoll-node/src/monitor.rs), `Launch::server` |
| Who may change the server count | `atoll-ops` | [control.rs](../../crates/atoll-ops/src/control.rs), the permission beside `"group.scale"` |
| Which permissions a built-in role gets | `atoll-auth` | [roles.rs](../../crates/atoll-auth/src/roles.rs), `BUILTINS` |
| How an operation appears to AI tools over MCP (Model Context Protocol) | `atoll-mcp` | [lib.rs](../../crates/atoll-mcp/src/lib.rs), `tool` |
| How Tern, the Studio assistant, shows a plan | `atoll-studio` | [assistant.rs](../../crates/atoll-studio/src/assistant.rs), `plan_view` |
| The picture on a map card | `atoll-studio` | [map_picture.rs](../../crates/atoll-studio/src/map_picture.rs), `MapPicture` |
| How the 3D map zooms | `atoll-mapview` | [camera.rs](../../crates/atoll-mapview/src/camera.rs), `Camera::zoom` |
| A button used throughout Studio | `atoll-ui` | [controls.rs](../../crates/atoll-ui/src/controls.rs), `Button` |
| Studio's colors | `atoll-ui` | [design/tokens.json](../../design/tokens.json), `theme.dark` and `theme.light`. Check the [style guide](../style-guide/README.md). |

## How do I search?

Run these from the repository root. `git grep` searches tracked files.
`-F` treats a dot or question mark as text. `-w` matches a whole word.

```sh
git grep -n -F '"group.scale"' -- crates/atoll-ops/src
git grep -n -F 'How many should run?' -- crates/atoll-studio/src
git grep -n -F 'Manual overrides require a future expiry' -- crates
git grep -n -F 'scale_input(' -- crates/atoll-studio/src
git grep -n -w ScaleGroup -- crates
```

1. Look at the first result in `control.rs`. Operation names have a dot
   between parts, as in `group.scale` or `group.scaling.set`. Each part
   starts with a lowercase letter and can also contain digits and underscores.
   The file imports `atoll_control` as `domain`. Replace the underscore
   with a hyphen to find the crate folder, `atoll-control`.
2. Search for a sentence to find a field or an error. If a number or a
   player name changes, search for the words beside it.
3. Search for calls to the helper. Here `groups.rs` and its test share a
   parent module, [instances.rs](../../crates/atoll-studio/src/instances.rs).
   Follow `mod tests` to [instances/tests.rs](../../crates/atoll-studio/src/instances/tests.rs).
   Leaving out `expires_at` breaks `only_ready_buffers_need_an_expiring_scale_request`.
4. Search for the type to find other users, including integration tests
   under `tests/`. In `atoll-ops`, [tests/all/main.rs](../../crates/atoll-ops/tests/all/main.rs)
   includes `control.rs` with `mod control`. For a whole Studio page, look in
   [route_tests/servers.rs](../../crates/atoll-studio/src/route_tests/servers.rs).
   These tests open a URL in a test version of Studio and check the page.

**It worked if you found where Studio sets the time and where Atoll
rejects a request without it.** In [the operation tests](../../crates/atoll-ops/tests/all/control.rs),
`ready_buffer_counts_allocations_and_only_accepts_temporary_overrides`
checks that the server refuses a missing time and keeps the original rule
when the temporary count is valid.

## If you come from Java plugins

[Paper plugins](from-paper.md) don't load here. For a game, start with
the [game SDK](../../crates/atoll-game-sdk/src/game.rs), the Rust library
that your rules use to talk to the server.

| In a Java plugin | In Atoll |
| --- | --- |
| Plugin | A [game component](game-rules.md) for match rules. Network features live in the platform's Rust crates. |
| `onEnable` | `Game::new` creates the game for one match. `Game::round_started` runs each round. |
| Event listener | `Game::player_joined` for joins, `Game::input` for events like using an item. |
| Command | For a network command, follow `player_command` in [the proxy](../../crates/atoll-proxy/src/session/games.rs). |
| `config.yml` | `Ctx::setting` reads game settings. Your [game project](../../crates/atoll/src/games/project.rs) uses `game.json` for local tests. Set the network game's rules in Studio. |
| Permission | Staff roles grant operation permissions. Game code requests separate [permissions for host calls](game-rules.md#what-the-game-can-ask-for). |
| Scheduler | With the `timers` permission, `Ctx::after` schedules a callback in ticks. Handle the tag in `Game::timer`. |
| NMS (server internals) | [atoll-pumpkin](../../crates/atoll-pumpkin/src/lib.rs) wraps the engine. A game can use only the [game interface](../../crates/atoll-game-sdk/wit/game.wit). |
| BungeeCord messages | To move a player, trusted platform code calls [`SwitchHandle::switch`](../../crates/atoll-proxy/src/control.rs). Games can't send arbitrary proxy messages. |

## Hands off or ask first

- Discuss engine changes before editing `vendor/pumpkin/`. Keep engine
  details in `atoll-pumpkin` and Java packets in [atoll-wire](../../crates/atoll-wire/src/lib.rs).
  Record each agreed patch in the [patch log](../../vendor/PATCHES.md).
- Keep GPL code out of the entire dependency trees of `atoll-types`,
  `atoll-client` and `atoll-game-sdk`. See the [license checks](../development/ci.md#fast-checks).
- Edit the inputs to generated files. [`cargo xtask tokens`](../../xtask/src/tokens.rs)
  turns the design colors and other values into [tokens.css](../../design/tokens.css).
  The [`openapi_snapshot` test](../../crates/atoll-api/tests/openapi.rs) generates
  [openapi.json](../api/openapi.json) from the registry when `ATOLL_BLESS_OPENAPI=1`.
  Review the API change before updating that file.
- For game calls, the [SDK](../../crates/atoll-game-sdk/src/lib.rs) and
  [host](../../crates/atoll-game-host/src/lib.rs) generate Rust bindings
  from [game.wit](../../crates/atoll-game-sdk/wit/game.wit) at compile time.
  Start with [Give games a new ability](add-a-game-ability.md).
- Discuss changes to stored formats first. Check [how older data will load](../architecture/store-versions.md)
  and how to upgrade it. [`Store` in embedded.rs](../../crates/atoll-store/src/embedded.rs)
  implements `migrate` for versioned tables.

## Where is my network's data?

[`atoll up`](../../crates/atoll/src/bootstrap.rs) uses `~/.atoll/control`
by default. If you passed `--data-dir`, start there instead.

| Under that folder | What writes it |
| --- | --- |
| `atoll.redb` | `atoll-store` saves records such as the group and its assignments here. |
| `blobs/` | [atoll-store](../../crates/atoll-store/src/blob.rs) saves large files by a hash of their contents. |
| `node/dev/instances/<id>/<generation>/` | [atoll-node](../../crates/atoll-node/src/local.rs) gives each launch of an instance a number called its generation. Its monitor writes `status.json`, `stdout.log` and `stderr.log` here. |
| `proxy/sanctions/` and `proxy/content/` | [atoll-proxy](../../crates/atoll-proxy/src/sanctions/replica.rs) caches moderation decisions and uses [atoll-kraken](../../crates/atoll-kraken/src/client/cache.rs) to cache published content. |
| `build/` | [atoll-build](../../crates/atoll-build/src/host.rs) works on open building projects here. Saved versions go into the store. |

> **Careful.** Never edit the data folder by hand. It contains credentials
> and files that belong together. Use **Servers** in Studio to read logs,
> and [back up](backups.md) and [restore](restore.md) the network as a unit.
