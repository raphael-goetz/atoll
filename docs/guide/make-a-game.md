# Make a game

Start from a template, change its values, let bots test it and publish it. No
compiler, network connection or AI model is needed. If you want your own rules,
[write the code yourself](#with-your-own-code).

Choose one of four templates.

| Template | Game |
| --- | --- |
| `capture` | Two teams fight for a hill. The first to reach the target wins. |
| `ring` | Two teams push each other out of a ring, best of several rounds. |
| `parkour` | A course with checkpoints. The fastest run wins. |
| [`ghost-house`](ghost-house.md) | Open locks in a haunted manor. Escape together or hunt the other players. |

Release archives carry all four components. From source, run
`cargo xtask games` once and start Atoll in the repository.

## In Studio

1. Open **Games**, choose a template and give the game a key, such as `hill`.
2. Change the seats, phase lengths, objective, kits, rewards and map markers.
   Most templates build a floor from the markers. Ghost House generates
   the manor and its markers from the seed.
3. **Review the new game** lists every entry it will write. **Apply** writes
   them to a Kraken draft. Players see nothing yet. A value that cannot work is
   listed with a button that leads to its field.
4. **Test with bots**. The result has five levels and a timeline of what
   happened.
5. **Deploy to development** starts the server group `game-hill`. The page
   shows which build each server runs.
6. **Publish** releases the game with its map, kits and rewards.

A test counts only for exactly what it tested. After any change to a kit, a
rule, the map or the component, publishing is refused until a new test passes.

## The five levels

| Level | Passed means |
| --- | --- |
| Definition | The entries are valid and fit together. |
| Build | The pinned component is there and belongs to the definition. |
| Startup | A server started a round with it. |
| Playability | Bots reached the objective. The other script ended with the named opponent winning or, if none was named, a draw. Replays agreed. |
| Release | All of this holds, and the draft can be submitted. |

A game that starts but cannot be won passes startup and fails playability. If
a limit ended the test, the report names it.

The test runs in a world of its own that is deleted afterwards. It gives no
rewards and stores no results. Scaffolded development games store results
as `dev.<key>`. Development results never count toward released game bests,
even when a template uses the released name. Atoll does not pay out
rewards yet, on any server.

## On the command line

Every step is an operation, so REST and MCP clients use the same names.

A game belongs to one network, so each command names it with `--scope`.
`atoll ops call network.list` shows the ID.

```sh
atoll ops call game.template.list --scope '{"network":"<id>"}'
atoll ops call game.scaffold --review --scope '{"network":"<id>"}' --input \
  '{"template":"capture","key":"hill","name":"Hill","values":{"numbers":{"target":5}}}'
atoll ops call game.test --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.report --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.deploy --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.publish --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
atoll ops call game.rollback --review --input '{"key":"hill"}' \
  --scope '{"network":"<id>"}'
```

Values you leave out are the template's own, also when you scaffold the same
key again. `game.get` shows the values, problems, reports, builds and servers.
With an agent or API token, `game.scaffold`, `game.build.push`, `game.deploy`,
`game.reload` and `game.rollback` stop at the plan until a staff session confirms it with
`plan.approve`. A draft made with a token also needs the approval of a person
before it is published.

To restore an older release, or to change a kit or an item of a game in another
Kraken draft, test the game with `"draft_id"` set to that draft. After an
update of Atoll, a game needs a new test before its next change is published.

## Let players in

Map a host name to the group with `queue.settings.set`, as described in
[From a queue](../architecture/game-host.md#delivery-and-durable-results).
`game.get` shows the `group_id`.

New development groups run the `dev` distro. Players in a match are in Survival
there, as on an `arena` server, and nothing spawns unless the game does it.
Outside a match they are in Creative. Redstone, water and light still
[differ from an arena](../architecture/distros.md#development-sessions).

The scaffolder refuses to deploy when the environment `dev` is marked as
production. An idle server stops after 30 minutes by default. To try the game again, use `group.scale` with
`replicas` set to 1. See [Development sessions](../architecture/autoscaling.md#development-sessions).

A second deployment and a rollback start the new server beside the old one.
On a local network give it a free port: `atoll up --game-ports 25600-25631`.
`Placement blocked` means that there is no room yet. Lobbies follow a
publication with a new server too, so repeat the command when the old servers
have stopped.

## With your own code

Do not build a stranger's project: like every Rust build, it can run any code
in it as you.

You need Rust with the target `wasm32-wasip2`. Atoll never compiles on the
server. Your own cargo does, on your machine.

```sh
atoll game new hill --template capture
cd hill
atoll game build .
atoll game check .
atoll game push . --key hill --scope '{"network":"<id>"}'
```

- `new` writes the template's source to `src/lib.rs`, the SDK with its bindings
  to `sdk/`, and `game.json` with the settings of a local test and the suite.
- `build` prints the digest of the component. The first build downloads
  `wit-bindgen`.
- `check` plays the suite on your machine, with the limits of `game.test`.
  `cargo test` does both. A broken objective or a timer that outlives its round
  fails it.
- `push` uploads the component. The host checks its digest, size and interface
  and starts it, once for the plan and again when you apply it. Then it is the
  development build of the game `hill`, which has to exist already. A component
  has at most 8 MiB. Test it again before you publish.

The suite is data: steps for the bots (`walk`, `hear`, `wait`), the expected
winner, and the steps of the failure path. With `push`, your suite replaces the
template's. The plan shows both, and the report says `"suite": "author"`: it
proves only what you chose to ask. The settings on your network come
from the game's entries, not from `game.json`.

## Try a build without restarting the server

After `atoll game push`, use `game.reload` on a running `dev` server. The game
must use the same world and server runtime. Use `game.get` to find the group
and `instance.list` to find its current instance ID and generation.

```sh
atoll ops call game.reload --review --scope '{"network":"<id>"}' --input \
  '{"network_id":"<id>","group_id":"<group>","instance_id":"<instance>","generation":1,"key":"hill"}'
atoll ops call dev.profile.get --scope '{"network":"<id>"}' --input \
  '{"network_id":"<id>","group_id":"<group>","instance_id":"<instance>","generation":1}'
```

Replace the placeholders and generation in both commands. The first queues
the change. Check the second until its `sequence` matches the first. On
success, `accepted` is true and `build` shows the component for new matches.
On refusal the previous build stays available.

The server keeps the [secrets](#give-a-game-a-service-secret) that it got at
its start. A build that asks for another one is refused with its name: grant
it with `game.deploy`. If the new build asks for a secret that the server
holds, the reload needs `secrets.manage`, like a deployment.

A reload needs `network.write`.
Deploying or reloading by game key also needs `content.read`, `maps.read`,
`maps.release` and permission to release the selected map. Reading the profile
needs `dev.debug`. You can also see the build and acknowledgement in
`instance.list` under `runtime.dev`.

Current matches keep their builds. To try the change with the players in a
specific match, add `"match_id": 1` to the reload input, using the number from
`runtime.arena.matches`. This requires confirmation by staff with
`ops.production`. Review the round and player count in the plan. Queue-owned
matches cannot be restarted this way. If the round ends or changes before
delivery, the server refuses the swap. A successful swap aborts the active round and starts
a new one in the same world with the same players. The guest starts fresh.
Its private state and timers do not carry over. A scene that runs in the match
ends, and its viewers get their camera, HUD and title back.

On a development server, omit `build` from `arena.match.game` to use the
current default, as the queue does. An explicit digest selects those exact
bytes, including when you select the original build after a reload.

To try a previously pinned build, replace `"key":"hill"` with `"revision":1`.
Choose a revision of this server's template with the same map selectors and
roster. Only the game and its manifest may differ. A process restart restores
the deployed revision. Use `game.test` and `game.deploy` for a lasting change.

If the server's group follows a content environment, a new release starts a
new server beside the old one. Current matches finish on the old server with
the game that you tried. The new server starts with the deployed game. A
reload on the old server is refused from then on, so reload the game on the
new server once it is ready.
Groups created with the earlier `arena` distro still use rollouts.

## Give a game a service secret

Only grant credentials to a game, server build and node you trust. A game
that can read a credential can deliberately disclose it through gameplay.
Use a separate credential for each service and deployment environment.

An older project contains its own copy of the SDK and WIT. Use the current
`atoll game new` to create a fresh project alongside it. Update the old
project's `sdk/` from that copy, including `sdk/wit/game.wit`, before
rebuilding. Check for local edits first.

1. In `game.json`, add `"secrets"` to the existing `capabilities` array
   and add a top-level `"secrets": ["signing"]`. In Rust, read it with
   `ctx.secret("signing")` and borrow the value with `expose()`. Handle
   `HostError::Denied` safely. Local checks, build validation and `game.test`
   run without live credentials. The activation probe on a managed server
   can read granted secrets even if the build fails activation. Disable
   the feature when the credential is absent. Never put a fallback value
   in the game or its settings.
2. Review the names and capabilities in `game.json` before pushing.
   A normal staff `atoll game push` applies the development build without
   displaying its plan. Test the component again after pushing.
3. Use `secret.set` with `secrets.manage`. For the example above, supply
   `environment` as `dev`, `service` as `game-hill`, `name` as `signing`
   and the credential in `value`. Use 8 bytes to 8 KiB with no leading or
   trailing whitespace. Select the network explicitly. For multiline values,
   use the CLI and encode the line breaks in the JSON string. Pipe
   the complete JSON object from a credential manager into each command
   below. Review the first plan before applying it with identical input.
   Keep the value out of command arguments, shell history and project files.

   ```sh
   atoll ops call secret.set --scope '{"network":"<id>"}' --plan --input -
   atoll ops call secret.set --scope '{"network":"<id>"}' --apply "$PLAN_ID" --input -
   ```

4. As a staff member with `secrets.manage` and deployment rights, grant
   the requested names the server needs. Repeat the grant on each deployment.
   Omitting `secrets` grants nothing, including when you use **Deploy to
   development** in Studio. A rollback restores that build's grants.

   ```sh
   atoll ops call game.deploy --review --scope '{"network":"<id>"}' \
     --input '{"key":"hill","secrets":["signing"]}'
   ```

For a hand-written template, set `manifest.secrets` to an array of up to
16 distinct names. Use 1 to 64 lowercase letters, digits, dots, dashes or
underscores per name. The service is the group name. The environment is
the group's deployment environment, independent of the Kraken release.
Publishing the template and binding a revision with grants to a group both
require `secrets.manage`. The template plan shows the names. The game gets
only names it also requested. The standalone proxy keeps its own files.

### Rotate or delete a credential

Run `secret.set` again with the same scope and name and a new value.
Replacing an existing value in a production environment requires a staff
session with `ops.production`. Review the plan and pass its digest with
`--approve-plan "$DIGEST"` on the apply command above. Creating a new
value does not require that confirmation.
`secret.list` requires `secrets.read` and shows versions and
`stale_generations`. Replace those servers and check the list again.
It includes startups that received the old value but have yet to report
back. Revoke the old credential at its issuer when the switch is complete.
Atoll cannot erase a copy a running process already holds.

`secret.delete` takes the same scope and name without `value`. Deletion
requires staff confirmation with `ops.production` even in development.
A writable world stays online if its node cannot start the replacement
or a required secret is missing when the rollout would drain it. A new start
that requires a missing secret fails before the server launches. Its timeline
names the secret and template. A deleted entry stays on the list until the
last generation that received it exits. Older backups can still contain it.

## Limits

- Adding a template requires a new Atoll build.
- Markers are numbers in the form. The map browser shows the map but does not
  move them.
- Assets are not part of a project. Upload them in Studio.
- Game test reports have no performance numbers. Use a development profile
  for timings on a live server.
