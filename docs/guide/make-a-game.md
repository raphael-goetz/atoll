# Make a game

Start from a template, change its values, let bots test it and publish it. No
compiler, network connection or AI model is needed. If you want your own rules,
[write the code yourself](#with-your-own-code).

There are three templates:

| Template | Game |
| --- | --- |
| `capture` | Two teams fight for a hill. The first to reach the target wins. |
| `ring` | Two teams push each other out of a ring, best of several rounds. |
| `parkour` | A course with checkpoints. The fastest run wins. |

Release archives carry the three components. From source, run
`cargo xtask games` once and start Atoll in the repository.

## In Studio

1. Open **Games**, choose a template and give the game a key, such as `hill`.
2. Change the seats, phase lengths, objective, kits, rewards and map markers.
   The map is built from the markers: zones get a floor, and players get a
   place to stand.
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
| Playability | Bots reached the objective, the failure path had no winner, and a replay did the same. |
| Release | All of this holds, and the draft can be submitted. |

A game that starts but cannot be won passes startup and fails playability. If
a limit ended the test, the report names it.

The test runs in a world of its own that is deleted afterwards. It gives no
rewards and stores no results. Games on a development server do store their
results under the game's key. Atoll does not pay out rewards yet, on any
server.

## On the command line

Every step is an operation, so REST and MCP clients use the same names.

```sh
atoll ops call game.template.list
atoll ops call game.scaffold --review --input \
  '{"template":"capture","key":"hill","name":"Hill","values":{"numbers":{"target":5}}}'
atoll ops call game.test --review --input '{"key":"hill"}'
atoll ops call game.report --input '{"key":"hill"}'
atoll ops call game.deploy --review --input '{"key":"hill"}'
atoll ops call game.publish --review --input '{"key":"hill"}'
atoll ops call game.rollback --review --input '{"key":"hill"}'
```

Values you leave out are the template's own, also when you scaffold the same
key again. `game.get` shows the values, problems, reports, builds and servers.
A draft made with an agent or API token needs the approval of a person before
it is published.

## Let players in

Map a host name to the group with `queue.settings.set`, as described in
[From a queue](../architecture/game-host.md#delivery-and-durable-results).
`game.get` shows the `group_id`.

A second deployment and a rollback start the new server beside the old one.
On a local network give it a free port: `atoll up --game-ports 25600-25631`.

## With your own code

You need Rust with the target `wasm32-wasip2`. Atoll never compiles on the
server. Your own cargo does, on your machine.

```sh
atoll game new hill --template capture
cd hill
atoll game build .
atoll game check .
atoll game push . --key hill
```

- `new` writes the template's source to `src/lib.rs`, the SDK with its bindings
  to `sdk/`, and `game.json` with the settings of a local test and the suite.
- `build` prints the digest of the component. The first build downloads
  `wit-bindgen`.
- `check` plays the suite on your machine, with the limits of `game.test`.
  `cargo test` does both. A broken objective or a timer that outlives its round
  fails it.
- `push` uploads the component. The host checks its digest, size and interface,
  starts it once and makes it the development build of the game `hill`, which
  has to exist already. Test it again before you publish.

The suite is data: steps for the bots (`walk`, `hear`, `wait`), the expected
winner, and the steps of the failure path. The settings on your network come
from the game's entries, not from `game.json`.

## Limits

- There are three templates, and nobody can add one without a new Atoll build.
- Markers are numbers in the form. The map browser shows the map but does not
  move them.
- Assets are not part of a project. Upload them in Studio.
- Reports have no performance numbers, and a running server does not reload a
  build: it is replaced.
